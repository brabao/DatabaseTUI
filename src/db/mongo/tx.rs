//! Whether each operation of a session runs in a transaction (plan decisions 11 to 16).
//!
//! In autocommit, where every session starts, [`TxControl`] sends each operation as it is. In
//! manual mode ([`TxControl::set_manual`]) an operation that a transaction takes opens one, and
//! the others run in it until the caller commits or rolls back. Which one opens it is the
//! session's ([`OpensOn`]): the first of all, or the first write, and then a read before it runs
//! outside.
//!
//! - A write that a transaction does not take (DDL, `$out`, a capped or time-series
//!   collection: [`WriteOp::in_tx`] and [`MongoBackend::takes_tx_writes`]) commits what came
//!   before and runs outside. When that commit fails, it does not run.
//! - A read that a transaction does not take ([`reads_in_tx`]) runs outside, commits nothing
//!   and may not see what the transaction wrote.
//! - The transaction ends, for good, when anything that is or would be in it fails: a write or
//!   a read it takes (each batch of a cursor included), the lookup of a collection's type, its
//!   opening, or the commit before a write from outside. One dropped before its end (a cancel)
//!   counts as failed. That is decided here, not left to the server, which ends it after most
//!   errors but not all. Every later operation it would take, and every write, fails with the
//!   reason, and so does the commit: a script that catches the error and goes on never keeps
//!   half of what it wrote. It holds from the first operation that would open one, even when no
//!   transaction was open yet.
//! - An operation outside that fails ends nothing: catching the error of a `dropIndex` is
//!   common, and it changes nothing inside. Nor does an argument refused before anything is
//!   sent.
//!
//! The AI agent is asked before a write runs outside, so it is decided before it is sent:
//! [`TxControl::stays_inside`] says where it goes, and [`TxControl::write_at`] sends it there or
//! fails, whatever changed meanwhile.
//!
//! With [`OpensOn::Write`] the statements come one at a time, and [`TxControl::end_statement`]
//! undoes the transaction as soon as the statement that opened it fails: there is nothing else
//! in it to keep. The next commit, which may already be on its way, then says so instead of
//! succeeding. A transaction with the work of earlier statements waits for the caller.
//!
//! The server ends a transaction by itself some time after it opens, and says so only to
//! whoever asks. With [`OpensOn::Write`], where one waits for a person, [`TxControl::check_at`]
//! says when to ask and [`TxControl::check`] does it: a read that is no operation of the
//! transaction, so one that gets no answer ends nothing. The server may still run it then, and
//! what comes next in the transaction waits for it: a statement, until somebody cancels it; a
//! commit, which nobody can cancel, for two seconds ([`Msg::MongoTxCommitNotSent`]).
//!
//! Whatever finds that the server ended the transaction says [`Msg::MongoTxExpired`]; with
//! [`OpensOn::AnyOperation`], what the server said.
//!
//! It counts the writes as it sends them, in the session's [`WriteLog`]. After
//! [`TxControl::journal_statement`] it also keeps the log of the next statement: each write, where
//! it ran, and what became of each transaction. [`TxControl::end_statement`] closes it: what the
//! caller does later with the transaction is not in it. With
//! [`TxControl::reporting_to`] it also says, as it happens, that a transaction was opened, what
//! became of each commit that made way for a write from outside, and that the server had ended
//! the transaction ([`TxStep`]). A statement may do all of that more than once, and the state
//! it leaves tells only the last.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bson::{Bson, Document};
use tokio::runtime::Handle;
use tokio::sync::{mpsc::UnboundedSender, watch};

use super::backend::{
    CommitError, CursorRequest, DocStream, MongoBackend, TxSupport, TxWrites, DEFAULT_TX_LIFETIME,
};
use super::barrier::is_reserved;
use super::client::validate_read;
use super::writes::{Ns, WriteError, WriteLog, WriteOp, WriteReply};
use crate::db::journal::{Outcome, TxFate, WriteJournal, WriteName};
use crate::db::types::{StatementKind, TxState, TxStep};
use crate::db::DbError;
use crate::i18n::{tr, trf, Msg};

/// How long after the end of a transaction's lifetime the first check comes: the server looks
/// for the old ones from time to time.
const CHECK_GRACE: Duration = Duration::from_secs(1);

/// The time between two checks.
const CHECK_EVERY: Duration = Duration::from_secs(10);

/// How long a check waits for its answer.
const CHECK_LIMIT: Duration = Duration::from_secs(2);

/// How long a commit waits for a check that got no answer, before it is sent.
const COMMIT_WAIT: Duration = Duration::from_secs(2);

/// Which operation opens the transaction in manual mode, of those a transaction takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpensOn {
    /// The first one, for a script that runs whole: it all sees the same data. The caller ends
    /// the transaction, whatever happens in it.
    AnyOperation,
    /// The first write, for statements somebody runs one at a time: the server ends a
    /// transaction about a minute after it opens, and whoever only reads never has one. The
    /// transaction of a statement that fails is undone with it ([`TxControl::end_statement`]).
    Write,
}

/// Sends a session's operations, in a transaction or outside it (see the module
/// documentation). The clones share the transaction.
#[derive(Clone)]
pub struct TxControl {
    backend: Arc<dyn MongoBackend>,
    writes: WriteLog,
    opens_on: OpensOn,
    /// Whether the reads never go in the transaction ([`TxControl::outside`]).
    outside: bool,
    /// Who is told what happens to the transactions ([`TxControl::reporting_to`]).
    steps: Option<UnboundedSender<TxStep>>,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    /// Whether an operation may open a transaction ([`OpensOn`] says which).
    manual: bool,
    /// Whether the backend has a transaction open.
    open: bool,
    /// Why nothing else runs in the script's transaction, which may not have been opened yet.
    over: Option<End>,
    /// Something in the transaction, or its opening, was sent and has not ended. When nothing
    /// is running it was dropped halfway, which ends the transaction ([`State::ended`]).
    in_flight: bool,
    /// What the running statement found when it began.
    found: Found,
    /// What the next commit says of the last transaction, which is closed: why
    /// [`TxControl::undo`] undid it, once, or that nobody knows whether it was committed, every
    /// time.
    undone: Option<End>,
    /// When the open transaction was opened.
    opened: Option<Instant>,
    /// When the last check of the open transaction ended.
    checked: Option<Instant>,
    /// The collection of the last write in the open transaction.
    last: Option<Ns>,
    /// How long the server keeps a transaction open, once asked.
    lifetime: Option<Duration>,
    /// The writes completed in the open transaction.
    completed: u64,
    /// What [`MongoBackend::takes_tx_writes`] answered.
    takes_writes: HashMap<Ns, TxWrites>,
    /// Closes once the transaction [`TxControl::reset`] left behind is undone.
    leftover: Option<watch::Receiver<()>>,
    /// The log of the statement that is running, or of the next one, if anybody wants it.
    journal: Option<WriteJournal>,
}

/// The transaction a statement finds when it begins, while it is the same one.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Found {
    /// None: one that is open now was opened by the statement.
    #[default]
    Nothing,
    /// One with the work of earlier statements, `completed` writes ([`State::completed`]).
    Work { completed: u64 },
    /// One that had already ended.
    Over,
}

/// How a script's transaction ended before the caller ended it.
#[derive(Clone)]
enum End {
    /// Something in it failed.
    Failed(DbError),
    /// A commit was sent, and nobody knows what became of it.
    CommitUnknown,
}

impl End {
    /// What the operations after it get.
    fn error(&self) -> DbError {
        match self {
            End::Failed(why) => because(Msg::MongoTxFailed, why),
            End::CommitUnknown => commit_unknown(),
        }
    }
}

impl State {
    /// The transaction is no more.
    fn close(&mut self) {
        self.open = false;
        self.over = None;
        self.in_flight = false;
        self.found = Found::Nothing;
        self.completed = 0;
        self.opened = None;
        self.checked = None;
        self.last = None;
    }

    /// Ends the transaction, unless it already had: the first reason counts.
    fn end(&mut self, end: End) {
        self.completed = 0;
        self.over.get_or_insert(end);
    }

    /// How the transaction ended, if it did.
    fn ended(&self) -> Option<End> {
        let dropped = || self.in_flight.then(|| End::Failed(interrupted()));
        self.over.clone().or_else(dropped)
    }

    /// Whether there is a transaction to commit or roll back.
    fn is_open(&self) -> bool {
        self.open || self.over.is_some() || self.in_flight
    }
}

impl TxControl {
    /// Sends the operations to `backend`, in autocommit, and counts the writes in `writes`. In
    /// manual mode `opens_on` opens the transactions.
    pub fn new(backend: Arc<dyn MongoBackend>, writes: WriteLog, opens_on: OpensOn) -> TxControl {
        TxControl {
            backend,
            writes,
            opens_on,
            outside: false,
            steps: None,
            state: Arc::default(),
        }
    }

    /// The same transaction, with the writes counted in `writes`.
    pub fn counting_in(&self, writes: WriteLog) -> TxControl {
        TxControl {
            writes,
            ..self.clone()
        }
    }

    /// The same transaction, telling `steps` what the statements do to it. Not what the caller's
    /// own commits and rollbacks do, which answer the caller.
    pub fn reporting_to(&self, steps: UnboundedSender<TxStep>) -> TxControl {
        TxControl {
            steps: Some(steps),
            ..self.clone()
        }
    }

    fn report(&self, step: TxStep) {
        if let Some(steps) = &self.steps {
            // Nobody listens any more: nothing to do.
            let _ = steps.send(step);
        }
    }

    /// The log of the statement that begins next, which this writes until the statement ends.
    pub fn journal_statement(&self) -> WriteJournal {
        let mut state = self.lock();
        let found = match state.ended() {
            Some(End::CommitUnknown) => Some(TxFate::Unknown),
            Some(End::Failed(_)) => Some(TxFate::Undone),
            None => state.open.then_some(TxFate::Open),
        };
        let journal = WriteJournal::begin(found);
        state.journal = Some(journal.clone());
        journal
    }

    fn journal(&self) -> Option<WriteJournal> {
        self.lock().journal.clone()
    }

    /// The statement ended: its log says how it left the transaction, and nothing more.
    fn close_journal(&self) {
        let mut state = self.lock();
        let Some(journal) = state.journal.take() else {
            return;
        };
        let fate = match state.ended() {
            Some(End::CommitUnknown) => TxFate::Unknown,
            Some(End::Failed(_)) => TxFate::Undone,
            None if state.open => return,
            // The statement's own, undone with it.
            None => TxFate::Undone,
        };
        if journal.read().open_tx().is_some() {
            journal.now(fate);
        }
    }

    /// The same, for reads that never go in the transaction, nor open or end one.
    pub fn outside(&self) -> TxControl {
        TxControl {
            outside: true,
            ..self.clone()
        }
    }

    /// Turns manual mode on or off. An open transaction stays open.
    pub fn set_manual(&self, manual: bool) {
        self.lock().manual = manual;
    }

    /// How long the server keeps a transaction open, for [`TxControl::check_at`].
    pub fn set_lifetime(&self, lifetime: Duration) {
        self.lock().lifetime = Some(lifetime);
    }

    /// What [`TxControl::set_lifetime`] set.
    pub fn lifetime(&self) -> Option<Duration> {
        self.lock().lifetime
    }

    /// When to call [`TxControl::check`]: a little after the server may have ended the open
    /// transaction, then some time after each check. `None` without one, when it is already
    /// over or nobody knows what became of its commit, and always with
    /// [`OpensOn::AnyOperation`].
    pub fn check_at(&self) -> Option<Instant> {
        let state = self.lock();
        if self.opens_on == OpensOn::AnyOperation || !state.open || state.ended().is_some() {
            return None;
        }
        let lifetime = state.lifetime.unwrap_or(DEFAULT_TX_LIFETIME);
        match state.checked {
            Some(checked) => checked.checked_add(CHECK_EVERY),
            // One that never ends needs no check.
            None => state
                .opened?
                .checked_add(lifetime)?
                .checked_add(CHECK_GRACE),
        }
    }

    /// Asks the server whether the open transaction is still there, when there is one to check
    /// ([`TxControl::check_at`]). Without an answer in two seconds nothing changes.
    ///
    /// An error is why it is over, [`DbError::TxExpired`] when the server ended it by itself:
    /// it was undone as by [`TxControl::undo`], or is still open, over, if that failed. A lost
    /// connection undoes nothing.
    pub async fn check(&self, comment: &str) -> Result<(), DbError> {
        if self.check_at().is_none() {
            return Ok(());
        }
        let last = self.lock().last.clone();
        let answer = match &last {
            // Not through `inside`: dropping it ends nothing.
            Some(ns) => {
                let asked = self.backend.check_tx(ns, comment);
                let answer = tokio::time::timeout(CHECK_LIMIT, asked).await;
                answer.unwrap_or(Ok(()))
            }
            None => Ok(()),
        };
        self.lock().checked = Some(Instant::now());
        match answer {
            Ok(()) => Ok(()),
            Err(lost @ DbError::ConnectionLost(_)) => Err(lost),
            Err(why) => match self.undo(why.clone()).await {
                Err(lost @ DbError::ConnectionLost(_)) => Err(lost),
                _ => Err(why),
            },
        }
    }

    /// Whether there is a transaction for the caller to commit or roll back, one that failed
    /// included, even as it was being opened.
    pub fn is_open(&self) -> bool {
        self.lock().is_open()
    }

    /// The state of the transaction, between two operations: [`TxState::Failed`] when something
    /// ended it, and [`TxState::Unknown`] when nobody knows what became of its commit. Both stay
    /// until the caller commits, which says why, or rolls back.
    pub fn state(&self) -> TxState {
        let state = self.lock();
        match state.ended() {
            Some(End::CommitUnknown) => TxState::Unknown,
            Some(End::Failed(_)) => TxState::Failed,
            None if state.open => TxState::Open,
            None => TxState::Idle,
        }
    }

    /// A statement is about to run: what an earlier one left is not its own.
    pub fn begin_statement(&self) {
        let mut state = self.lock();
        state.undone = None;
        state.found = match state.ended() {
            Some(_) => Found::Over,
            None if state.open => Found::Work {
                completed: state.completed,
            },
            None => Found::Nothing,
        };
    }

    /// The end of the statement that began last, given how it ended. It only does something with
    /// [`OpensOn::Write`]:
    ///
    /// - When the statement failed and the transaction is one it opened, the transaction is
    ///   undone ([`TxControl::undo`]): nothing of another statement goes with it. If that fails
    ///   too, it is still open, over.
    /// - When a statement that wrote in the transaction of earlier ones was cancelled, the
    ///   transaction is over, wherever the cancel found it: nobody knows how much of the
    ///   statement is there. Any other failure outside the transaction leaves it open.
    /// - A statement that ended well although it ended the transaction, whose error it caught,
    ///   failed: nothing it wrote there stays.
    ///
    /// A commit whose outcome nobody knows is left for the caller to see, and so is the
    /// transaction of a lost connection, which goes with it.
    pub async fn end_statement<T>(&self, result: Result<T, DbError>) -> Result<T, DbError> {
        let result = self.settle_statement(result).await;
        self.close_journal();
        result
    }

    async fn settle_statement<T>(&self, result: Result<T, DbError>) -> Result<T, DbError> {
        if self.opens_on == OpensOn::AnyOperation
            || matches!(result, Err(DbError::ConnectionLost(_)))
        {
            return result;
        }
        let (open, found, ended, completed) = {
            let state = self.lock();
            let ended = state.ended();
            (state.is_open(), state.found, ended, state.completed)
        };
        if !open || found == Found::Over {
            return result;
        }
        let half_done = |e: &DbError| match found {
            Found::Work { completed: earlier } => e.is_cancelled() && completed > earlier,
            Found::Nothing | Found::Over => false,
        };
        let why = match (ended, &result) {
            (Some(End::CommitUnknown), _) => return result.and(Err(commit_unknown())),
            (Some(End::Failed(why)), _) => why,
            (None, Err(e)) if found == Found::Nothing || half_done(e) => e.clone(),
            // What failed was not in the transaction, which goes on.
            (None, _) => return result,
        };
        self.lock().end(End::Failed(why.clone()));
        let undone = found == Found::Nothing && self.undo(why.clone()).await.is_ok();
        let msg = if undone {
            Msg::MongoTxUndone
        } else {
            Msg::MongoTxFailed
        };
        result.and_then(|_| Err(because(msg, &why)))
    }

    /// Opens the cursor of `req`, in the transaction when it goes there.
    pub async fn open_cursor(
        &self,
        req: &CursorRequest,
        comment: &str,
    ) -> Result<Box<dyn DocStream>, DbError> {
        let in_tx = reads_in_tx(req);
        if self.takes_reads() {
            validate_read(req)?;
        }
        self.check_concern(in_tx, req.options())?;
        let tx = self.read(in_tx).await?;
        let opened = self.backend.open_cursor(req, tx, comment);
        if !tx {
            return opened.await;
        }
        Ok(Box::new(TxStream {
            stream: self.inside(opened).await?,
            tx: self.clone(),
        }))
    }

    /// `countDocuments`, in the transaction when it goes there.
    #[allow(clippy::too_many_arguments)]
    pub async fn count_documents(
        &self,
        ns: &Ns,
        filter: Document,
        skip: Option<u64>,
        limit: Option<u64>,
        options: &Document,
        comment: &str,
    ) -> Result<u64, DbError> {
        let Ns { db, coll } = ns;
        let in_tx = names_in_tx(db, coll);
        self.check_concern(in_tx, options)?;
        let tx = self.read(in_tx).await?;
        let counted = self
            .backend
            .count_documents(db, coll, filter, skip, limit, options, tx, comment);
        if tx {
            self.inside(counted).await
        } else {
            counted.await
        }
    }

    /// `distinct`, in the transaction when it goes there: a cluster never takes one.
    pub async fn distinct(
        &self,
        ns: &Ns,
        key: &str,
        filter: Document,
        options: &Document,
        comment: &str,
    ) -> Result<Vec<Bson>, DbError> {
        let Ns { db, coll } = ns;
        let mut in_tx = names_in_tx(db, coll);
        if in_tx && self.takes_reads() {
            in_tx = self.inside(self.backend.tx_support()).await? != TxSupport::Sharded;
        }
        self.check_concern(in_tx, options)?;
        let tx = self.read(in_tx).await?;
        let values = self
            .backend
            .distinct(db, coll, key, filter, options, tx, comment);
        if tx {
            self.inside(values).await
        } else {
            values.await
        }
    }

    /// Sends one write of `kind` where it goes, and counts it. The counting is in this future:
    /// an operation cancelled before its first poll was never sent, and one cancelled later
    /// has no end.
    pub async fn write(
        &self,
        op: WriteOp,
        kind: StatementKind,
        comment: &str,
    ) -> Result<WriteReply, WriteError> {
        let tx = self.place(&op, comment).await?;
        let method = op.name().to_owned();
        self.send(op, kind, tx, &method, comment).await
    }

    /// Whether the transaction takes `op`, which may be the write that opens it: `false` when
    /// `op` would run outside, for [`TxControl::write_at`]. In autocommit everything does.
    ///
    /// The type of the collection is looked up as before a write, and kept: one that fails with
    /// a transaction open ends it, and is the error. With none open there is nothing to lose,
    /// and the answer is `false`: nobody knows that it would stay inside.
    pub async fn stays_inside(&self, op: &WriteOp, comment: &str) -> Result<bool, DbError> {
        self.leftover_undone().await;
        if !self.is_active() {
            return Ok(false);
        }
        self.check_not_over()?;
        let Some(ns) = op.documents_of().filter(|_| op.in_tx()) else {
            return Ok(false);
        };
        if self.is_open() {
            return self.takes_writes(ns, comment).await;
        }
        match self.in_flight(self.type_takes_writes(ns, comment)).await {
            Err(lost @ DbError::ConnectionLost(_)) => Err(lost),
            answer => Ok(answer.is_ok_and(|takes| takes == TxWrites::Taken)),
        }
    }

    /// Whether `op` runs outside because its collection is capped, once
    /// [`TxControl::stays_inside`] said that it does: nobody is asked again.
    pub fn is_capped(&self, op: &WriteOp) -> bool {
        let ns = op.documents_of().filter(|_| op.in_tx());
        ns.is_some_and(|ns| self.lock().takes_writes.get(ns) == Some(&TxWrites::Capped))
    }

    /// [`TxControl::write`] where [`TxControl::stays_inside`] said: `inside` the transaction,
    /// where the server fails it if it no longer takes it, or outside, after committing the
    /// open one. `method` is what the script called ([`TxStep::Committing`]).
    pub async fn write_at(
        &self,
        op: WriteOp,
        kind: StatementKind,
        inside: bool,
        method: &str,
        comment: &str,
    ) -> Result<WriteReply, WriteError> {
        self.leftover_undone().await;
        self.put(&op, inside, method).await?;
        self.send(op, kind, inside, method, comment).await
    }

    /// Sends one write, in the transaction when `tx`, and counts it.
    async fn send(
        &self,
        op: WriteOp,
        kind: StatementKind,
        tx: bool,
        method: &str,
        comment: &str,
    ) -> Result<WriteReply, WriteError> {
        let one_document = matches!(op, WriteOp::InsertOne { .. });
        let halfway = op.may_fail_halfway();
        let documents = match &op {
            WriteOp::InsertMany { docs, .. } => docs.len() as u64,
            _ => 1,
        };
        let journal = self.journal();
        if let Some(journal) = &journal {
            let (db, coll) = op.target();
            let name = WriteName {
                method: method.to_owned(),
                db: db.to_owned(),
                coll: coll.map(str::to_owned),
            };
            journal.sent(name, tx);
        }
        self.writes.start(kind, tx);
        let sent = async {
            let answer = self.backend.write(op, tx, comment).await;
            if kind == StatementKind::Ddl {
                return answer.and_then(check_concern);
            }
            answer
        };
        let answer = if tx {
            // The transaction goes as a whole: nothing of an operation that failed stays.
            let answer = self.inside(async { sent.await.map_err(|e| e.error) }).await;
            self.lock().completed += u64::from(answer.is_ok());
            answer.map_err(Into::into)
        } else {
            sent.await
        };
        match &answer {
            Ok(reply) => self.writes.done(affected(reply), tx),
            Err(e) => count_failure(&self.writes, one_document, halfway, e, tx),
        }
        let known = match &answer {
            Ok(_) => Some(Outcome::Done),
            Err(e) => outcome(e, documents, halfway && !tx),
        };
        if let (Some(journal), Some(known)) = (journal, known) {
            journal.answered(known);
        }
        answer
    }

    /// Commits the open transaction; without one, talks to nobody, and fails once if the last
    /// one was undone by [`TxControl::undo`]. One that failed is undone, and the error says why.
    /// When nobody knows whether it was committed, the error is [`Msg::MongoCommitUnknown`] and
    /// it is still open, for [`TxControl::rollback`] to close what may be left of it on the
    /// server. Closed or not, every later commit says the same until a statement begins: none
    /// of them would know.
    ///
    /// With [`Msg::MongoTxCommitNotSent`] nothing was sent, and the transaction is as it was:
    /// this can be called again.
    pub async fn commit(&self) -> Result<(), DbError> {
        self.leftover_undone().await;
        if !self.is_open() {
            let mut state = self.lock();
            return match state.undone.take() {
                None => Ok(()),
                Some(End::Failed(why)) => Err(because(Msg::MongoTxUndone, &why)),
                Some(End::CommitUnknown) => {
                    state.undone = Some(End::CommitUnknown);
                    Err(commit_unknown())
                }
            };
        }
        let ended = self.lock().ended();
        let end = match ended {
            Some(end) => end,
            None => {
                self.ready_to_commit().await?;
                match self.send_commit().await {
                    Ok(()) => return Ok(()),
                    Err(End::CommitUnknown) => return Err(commit_unknown()),
                    Err(end) => end,
                }
            }
        };
        let undone = self.rollback().await;
        Err(match end {
            End::Failed(why) if undone.is_ok() => because(Msg::MongoTxUndone, &why),
            // It is still open, for a rollback to try again.
            end => end.error(),
        })
    }

    /// Undoes the open transaction; without one, talks to nobody. When it fails the
    /// transaction is still open, over, and this can be called again.
    pub async fn rollback(&self) -> Result<(), DbError> {
        self.leftover_undone().await;
        if !self.is_open() {
            return Ok(());
        }
        // What stands if it fails, or if nobody waits for it.
        self.lock().end(End::Failed(interrupted()));
        self.backend.abort_tx().await?;
        let mut state = self.lock();
        if matches!(state.over, Some(End::CommitUnknown)) {
            state.undone = Some(End::CommitUnknown);
        }
        state.close();
        Ok(())
    }

    /// Undoes the open transaction because of `why`, which nobody asked for: the next
    /// [`TxControl::commit`] without a transaction fails with it, unless a statement begins
    /// before. That commit says nothing of a transaction that was not there, and of one whose own
    /// commit got no answer, which may have been applied, it says that. When this fails the
    /// transaction is still open, over, as in [`TxControl::rollback`].
    pub async fn undo(&self, why: DbError) -> Result<(), DbError> {
        let known = {
            let mut state = self.lock();
            if !state.is_open() {
                return Ok(());
            }
            state.end(End::Failed(why.clone()));
            !matches!(state.over, Some(End::CommitUnknown))
        };
        self.rollback().await?;
        if known {
            self.lock().undone = Some(End::Failed(why));
        }
        Ok(())
    }

    /// Goes back to autocommit, as new. A transaction left open is undone in the background;
    /// the next operation waits for that.
    pub fn reset(&self) {
        let mut state = self.lock();
        let was = std::mem::take(&mut *state);
        let open = was.is_open();
        state.leftover = was.leftover;
        state.lifetime = was.lifetime;
        // Without a runtime the next `begin_tx` undoes it.
        let Some(runtime) = Handle::try_current().ok().filter(|_| open) else {
            return;
        };
        let (undone, leftover) = watch::channel(());
        state.leftover = Some(leftover);
        let backend = self.backend.clone();
        runtime.spawn(async move {
            let _ = backend.abort_tx().await;
            drop(undone);
        });
    }

    /// Waits for the transaction [`TxControl::reset`] left to be undone, if there is one.
    async fn leftover_undone(&self) {
        let leftover = self.lock().leftover.clone();
        if let Some(mut leftover) = leftover {
            // Nothing is ever sent: it ends when the sender is dropped.
            while leftover.changed().await.is_ok() {}
            self.lock().leftover = None;
        }
    }

    /// Whether operations go in a transaction: in manual mode, or while one is open.
    fn is_active(&self) -> bool {
        let state = self.lock();
        state.manual || state.is_open()
    }

    /// Whether a read goes in the transaction, when the server takes it there: opening it, or
    /// only when it is open.
    fn takes_reads(&self) -> bool {
        if self.outside {
            return false;
        }
        match self.opens_on {
            OpensOn::AnyOperation => self.is_active(),
            OpensOn::Write => self.is_open(),
        }
    }

    /// Runs something in the transaction, or that places something there: an error ends it, and
    /// so does dropping this future before its end, after which nothing here runs. The mark that
    /// one leaves is kept: this does not take it for its own.
    async fn inside<T>(&self, op: impl Future<Output = Result<T, DbError>>) -> Result<T, DbError> {
        let answer = self.in_flight(op).await.map_err(|e| self.own(e));
        if let Err(e) = &answer {
            if matches!(e, DbError::TxExpired(_)) {
                self.report(TxStep::Expired);
                if let Some(journal) = self.journal() {
                    journal.expired();
                }
            }
            if self.is_active() {
                self.lock().end(End::Failed(e.clone()));
            }
        }
        answer.map_err(shown)
    }

    /// Runs `op` so that dropping this future before its end ends the transaction. What `op`
    /// answers does not.
    async fn in_flight<T>(&self, op: impl Future<Output = T>) -> T {
        {
            let mut state = self.lock();
            if state.in_flight {
                state.end(End::Failed(interrupted()));
            }
            state.in_flight = true;
        }
        let answer = op.await;
        self.lock().in_flight = false;
        answer
    }

    /// The error of an operation of the transaction as this keeps it: a caller that ends its own
    /// transactions gets the server's text, whatever it says.
    fn own(&self, e: DbError) -> DbError {
        match e {
            DbError::TxExpired(message) if self.opens_on == OpensOn::AnyOperation => {
                DbError::Query {
                    message,
                    position: None,
                }
            }
            e => e,
        }
    }

    /// Refuses a read with a `readConcern` that would go in the transaction: the driver does
    /// too, but as a failure that ends it. `in_tx` is as in [`TxControl::read`].
    fn check_concern(&self, in_tx: bool, options: &Document) -> Result<(), DbError> {
        if in_tx && self.takes_reads() && options.contains_key("readConcern") {
            let msg = match self.opens_on {
                OpensOn::Write => Msg::MongoReadConcernInTx,
                // Nobody asked for this one: the text says that there is one.
                OpensOn::AnyOperation => Msg::MongoReadConcernInScript,
            };
            return Err(DbError::Query {
                message: tr(msg).to_owned(),
                position: None,
            });
        }
        Ok(())
    }

    /// Whether a read goes in the transaction, which is then open. `in_tx` is whether the
    /// server takes it there.
    async fn read(&self, in_tx: bool) -> Result<bool, DbError> {
        if self.outside {
            return Ok(false);
        }
        self.leftover_undone().await;
        if !in_tx || !self.takes_reads() {
            return Ok(false);
        }
        self.join().await?;
        Ok(true)
    }

    /// Whether `op` goes in the transaction, which is then open. Before one that does not, the
    /// transaction is committed.
    async fn place(&self, op: &WriteOp, comment: &str) -> Result<bool, DbError> {
        self.leftover_undone().await;
        if !self.is_active() {
            return Ok(false);
        }
        self.check_not_over()?;
        let inside = match op.documents_of().filter(|_| op.in_tx()) {
            Some(ns) => self.takes_writes(ns, comment).await?,
            None => false,
        };
        self.put(op, inside, op.name()).await?;
        Ok(inside)
    }

    /// Makes the transaction ready for `op`, called as `method`: open when it goes `inside`,
    /// else committed.
    async fn put(&self, op: &WriteOp, inside: bool, method: &str) -> Result<(), DbError> {
        self.check_not_over()?;
        if inside {
            self.join().await?;
            self.lock().last = op.documents_of().cloned();
            return Ok(());
        }
        if self.lock().open {
            self.ready_to_commit().await?;
            self.report(TxStep::Committing {
                before: method.to_owned(),
            });
            let committed = self.send_commit().await;
            self.report(match &committed {
                Ok(()) => TxStep::Committed,
                Err(End::Failed(_)) => TxStep::Refused,
                Err(End::CommitUnknown) => TxStep::Unanswered,
            });
            committed.map_err(|end| end.error())?;
        }
        if op.documents_of().is_none() {
            // It may change the type of a collection.
            self.lock().takes_writes.clear();
        }
        Ok(())
    }

    /// Opens the transaction if there is none.
    async fn join(&self) -> Result<(), DbError> {
        self.check_not_over()?;
        let open = self.lock().open;
        if !open {
            self.inside(self.backend.begin_tx()).await?;
            let mut state = self.lock();
            state.open = true;
            state.opened = Some(Instant::now());
            if let Some(journal) = &state.journal {
                journal.opened();
            }
            drop(state);
            self.report(TxStep::Opened);
        }
        Ok(())
    }

    fn check_not_over(&self) -> Result<(), DbError> {
        let ended = self.lock().ended();
        ended.map_or(Ok(()), |end| Err(end.error()))
    }

    /// Waits for what runs in the open transaction, for [`COMMIT_WAIT`] at most, before
    /// [`TxControl::send_commit`]. Nothing was sent yet: failing, or dropped before its end, it
    /// changes nothing.
    async fn ready_to_commit(&self) -> Result<(), DbError> {
        let free = tokio::time::timeout(COMMIT_WAIT, self.backend.tx_free()).await;
        free.map_err(|_| DbError::Query {
            message: tr(Msg::MongoTxCommitNotSent).to_owned(),
            position: None,
        })
    }

    /// Commits the open transaction and counts what it kept. When it fails the transaction
    /// stays, over: a script that catches the error must not start another one.
    async fn send_commit(&self) -> Result<(), End> {
        let completed = {
            let mut state = self.lock();
            let completed = state.completed;
            // What stands if nobody waits for the answer.
            state.end(End::CommitUnknown);
            if let Some(journal) = &state.journal {
                journal.now(TxFate::Unknown);
            }
            completed
        };
        self.writes.committing();
        let answer = self.backend.commit_tx().await;
        let mut state = self.lock();
        match answer {
            Ok(()) => {
                state.close();
                if let Some(journal) = &state.journal {
                    journal.now(TxFate::Committed);
                }
                self.writes.committed(completed);
                Ok(())
            }
            Err(CommitError::Unknown) => Err(End::CommitUnknown),
            Err(CommitError::Refused(why)) => {
                self.writes.not_committed();
                let expired = matches!(why, DbError::TxExpired(_));
                if expired {
                    self.report(TxStep::Expired);
                }
                match &state.journal {
                    Some(journal) if expired => journal.expired(),
                    Some(journal) => journal.now(TxFate::Undone),
                    None => {}
                }
                let end = End::Failed(self.own(why));
                state.over = Some(end.clone());
                Err(end)
            }
        }
    }

    /// Whether a transaction takes writes to `ns`. Not knowing ends it.
    async fn takes_writes(&self, ns: &Ns, comment: &str) -> Result<bool, DbError> {
        let takes = self.inside(self.type_takes_writes(ns, comment)).await?;
        Ok(takes == TxWrites::Taken)
    }

    /// Whether the type of `ns` lets a transaction write to it, asked once for each collection.
    async fn type_takes_writes(&self, ns: &Ns, comment: &str) -> Result<TxWrites, DbError> {
        let known = self.lock().takes_writes.get(ns).copied();
        if let Some(takes) = known {
            return Ok(takes);
        }
        let takes = self.backend.takes_tx_writes(ns, comment).await?;
        self.lock().takes_writes.insert(ns.clone(), takes);
        Ok(takes)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // Each change is one step: valid after any panic.
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// A cursor that reads in the transaction: a batch that fails ends it.
struct TxStream {
    stream: Box<dyn DocStream>,
    tx: TxControl,
}

#[async_trait]
impl DocStream for TxStream {
    fn in_tx(&self) -> bool {
        true
    }

    async fn next_batch(&mut self, max: usize) -> Result<Vec<Document>, DbError> {
        // The server would only say that there is no transaction, not what ended it.
        self.tx.check_not_over()?;
        let batch = self.stream.next_batch(max);
        if self.tx.takes_reads() {
            self.tx.inside(batch).await
        } else {
            // Its transaction ended, and there is no other to end.
            batch.await.map_err(|e| shown(self.tx.own(e)))
        }
    }
}

/// How a commit that somebody asked for ([`TxControl::commit`]) did not work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitFailure {
    /// It was not sent: the transaction is still open.
    NotSent,
    /// It got no definite answer: it may have been applied.
    Unknown,
    /// The server had ended the transaction by itself: nothing was saved.
    Expired,
    /// Any other reason: nothing was saved.
    Refused,
}

/// What `e`, the error of a commit of an attended session, means. The texts of
/// the server are always inside another one, so none is taken for one of these.
pub fn commit_failure(e: &DbError) -> CommitFailure {
    let is = |msg| matches!(e, DbError::Query { message, .. } if message == tr(msg));
    if is(Msg::MongoTxCommitNotSent) {
        CommitFailure::NotSent
    } else if is(Msg::MongoCommitUnknown) {
        CommitFailure::Unknown
    } else if is(Msg::MongoTxExpired) {
        CommitFailure::Expired
    } else {
        CommitFailure::Refused
    }
}

/// The error of a commit that got no definite answer.
fn commit_unknown() -> DbError {
    DbError::Query {
        message: tr(Msg::MongoCommitUnknown).to_owned(),
        position: None,
    }
}

/// The error of an operation in a transaction where an earlier one was dropped halfway, and of
/// its commit.
pub(crate) fn interrupted() -> DbError {
    DbError::Query {
        message: tr(Msg::MongoTxInterrupted).to_owned(),
        position: None,
    }
}

/// `e` as a statement or a commit fails with it: nobody else is told apart a transaction that
/// the server ended ([`DbError::TxExpired`]).
fn shown(e: DbError) -> DbError {
    match e {
        DbError::TxExpired(_) => DbError::Query {
            message: tr(Msg::MongoTxExpired).to_owned(),
            position: None,
        },
        e => e,
    }
}

/// `msg`, which says what became of the transaction, with `why`; only the latter when the
/// server ended it, which says both.
fn because(msg: Msg, why: &DbError) -> DbError {
    let error = match why {
        DbError::TxExpired(_) => return shown(why.clone()),
        DbError::Query { message, .. } => message.clone(),
        other => other.localized(),
    };
    DbError::Query {
        message: trf(msg, &[("error", &error)]),
        position: None,
    }
}

/// The stages the server refuses in a transaction, sorted. `$out` and `$merge` are writes.
const STAGES_OUTSIDE: &[&str] = &[
    "$changeStream",
    "$collStats",
    "$currentOp",
    "$indexStats",
    "$listCatalog",
    "$listClusterCatalog",
    "$listLocalSessions",
    "$listSampledQueries",
    "$listSearchIndexes",
    "$listSessions",
    "$planCacheStats",
    "$querySettings",
    "$queryStats",
    "$rankFusion",
    "$scoreFusion",
    "$search",
    "$searchMeta",
    "$shardedDataDistribution",
    "$unionWith",
    "$vectorSearch",
];

/// Whether the server takes this read in a transaction: not on its own databases and
/// collections, nor an `aggregate` of a whole database or with one of the stages it refuses
/// there, the pipelines inside `$lookup` and `$facet` included. A view that has one of them is
/// not told apart.
pub fn reads_in_tx(req: &CursorRequest) -> bool {
    match req {
        CursorRequest::Find { db, coll, .. } => names_in_tx(db, coll),
        CursorRequest::Aggregate {
            db, coll, pipeline, ..
        } => {
            coll.as_ref().is_some_and(|coll| names_in_tx(db, coll))
                && pipeline.iter().all(stage_in_tx)
        }
    }
}

/// Whether the server takes operations on `db.coll` in a transaction, by the name.
pub(crate) fn names_in_tx(db: &str, coll: &str) -> bool {
    !is_reserved(db, coll)
}

fn stage_in_tx(stage: &Document) -> bool {
    let pipeline = |b: &Bson| {
        let stages = b.as_array().into_iter().flatten();
        stages.filter_map(Bson::as_document).all(stage_in_tx)
    };
    stage.iter().all(|(name, body)| {
        !STAGES_OUTSIDE.contains(&name.as_str())
            && match (name.as_str(), body) {
                ("$lookup", Bson::Document(lookup)) => lookup.get("pipeline").is_none_or(pipeline),
                ("$facet", Bson::Document(facets)) => facets.values().all(pipeline),
                _ => true,
            }
    })
}

/// The reply to a command the engine wrote, as an error when its write concern failed: the
/// driver leaves that in the reply, and the user would see a plain success.
fn check_concern(reply: WriteReply) -> Result<WriteReply, WriteError> {
    let failed = match &reply {
        WriteReply::Command(reply) => reply.get("writeConcernError"),
        _ => None,
    };
    let Some(failed) = failed else {
        return Ok(reply);
    };
    let text = failed.as_document().and_then(|d| d.get_str("errmsg").ok());
    let text = text.map_or_else(|| failed.to_string(), str::to_string);
    Err(WriteError {
        error: DbError::Query {
            message: trf(Msg::MongoWriteConcernFailed, &[("error", &text)]),
            position: None,
        },
        applied: true,
        refused: false,
        inserted: 0,
    })
}

/// How many documents `reply` says were inserted, modified, upserted or deleted; `None` when
/// it does not count them.
fn affected(reply: &WriteReply) -> Option<u64> {
    match reply {
        WriteReply::InsertedOne(_) => Some(1),
        WriteReply::InsertedMany(ids) => Some(ids.len() as u64),
        WriteReply::Updated {
            modified,
            upserted_id,
            ..
        } => Some(modified + u64::from(upserted_id.is_some())),
        WriteReply::Deleted(n) => Some(*n),
        WriteReply::Found(found) => Some(u64::from(found.is_some())),
        WriteReply::Ran | WriteReply::Dropped(_) | WriteReply::Command(_) => None,
    }
}

/// Counts a failed write in `log`. One known to have changed data counts as done: the
/// document of an `insertOne` (`one_document`), those of an `insertMany`, and for the rest no
/// number, which the server did not say. One the server failed may have changed some documents
/// if it writes to many (`halfway`, [`WriteOp::may_fail_halfway`]); one that was never sent
/// ([`WriteError::refused`]) changed none. One that ends the statement without the server's
/// answer (a lost connection) has no end: it may have been applied.
fn count_failure(log: &WriteLog, one_document: bool, halfway: bool, e: &WriteError, tx: bool) {
    if e.applied {
        let inserted = if one_document { 1 } else { e.inserted };
        log.done((inserted > 0).then_some(inserted), tx);
    } else if matches!(e.error, DbError::Query { .. }) {
        log.failed(e.inserted, halfway && !e.refused, tx);
    }
}

/// What is known of a write that failed with `e`, one of `documents` documents. `halfway` is as in
/// [`count_failure`]. `None` when it got no answer.
fn outcome(e: &WriteError, documents: u64, halfway: bool) -> Option<Outcome> {
    if e.applied {
        // All of it is there, and only its write concern failed, unless an `insertMany` stopped.
        let some = e.inserted > 0 && e.inserted < documents;
        return Some(if some {
            Outcome::Partial
        } else {
            Outcome::Done
        });
    }
    let answered = matches!(e.error, DbError::Query { .. });
    answered.then_some(if halfway && !e.refused {
        Outcome::Partial
    } else {
        Outcome::Failed
    })
}

#[cfg(test)]
mod tests;
