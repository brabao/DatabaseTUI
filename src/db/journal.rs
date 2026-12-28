//! What a statement wrote, in order, and what became of it: the log a session keeps for whoever
//! has to tell somebody what was saved (the AI agent's session on MongoDB,
//! [`Session::write_journal`](super::Session::write_journal)).
//!
//! The session writes each fact as it happens, so whoever holds the [`WriteJournal`] can read
//! it at any time: also when the statement never ended, its engine was given up or the
//! connection was lost. What it says then is what was known: an operation without an answer
//! is [`Outcome::Unanswered`], which leaves its fate open only outside a transaction, since one
//! inside goes with the transaction; and a transaction whose commit was sent is
//! [`TxFate::Unknown`] until the answer comes. A statement that ended never changes its log again.

use std::sync::{Arc, Mutex, MutexGuard};

/// What became of a transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TxFate {
    /// It is open: what happens to it later is not in the log.
    Open,
    /// It was committed.
    Committed,
    /// It was undone, or failed and can only be undone.
    Undone,
    /// Its commit was sent, and nobody knows whether it was applied.
    Unknown,
}

/// What is known of an operation that was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// It has no answer.
    Unanswered,
    /// It worked.
    Done,
    /// It ran, and the server could not say that it stays: its write concern failed.
    Unconfirmed,
    /// It failed, and may have changed some of the documents.
    Partial,
    /// It failed and changed nothing.
    Failed,
}

/// Which operation it is, and where it writes. Only `method` and `stage` are the app's own
/// words; the other names come from the script.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WriteName {
    /// The method, e.g. `insertOne`, or `bulkWrite insertOne` for an item of a `bulkWrite`.
    pub method: String,
    /// The command that a `runCommand` sent.
    pub command: Option<String>,
    /// The `$out` or `$merge` that writes: the collection is then the one it writes to.
    pub stage: Option<&'static str>,
    /// The database.
    pub db: String,
    /// The collection, if it names one.
    pub coll: Option<String>,
}

/// Operations in a row that differ in nothing the log keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteGroup {
    /// The operation.
    pub name: WriteName,
    /// The transaction it ran in, a position of [`StatementWrites::txs`]; `None` outside one.
    pub tx: Option<usize>,
    /// What is known of each.
    pub outcome: Outcome,
    /// How many there are.
    pub times: u64,
}

/// What a statement wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatementWrites {
    /// The first of the transactions was open when the statement began.
    pub held: bool,
    /// The transactions, in order; only the last one can be open.
    pub txs: Vec<TxFate>,
    /// The operations it sent, in order.
    pub writes: Vec<WriteGroup>,
    /// The server had ended one of the transactions by itself.
    pub expired: bool,
}

impl StatementWrites {
    /// The log of a statement that finds a transaction with this fate, or none.
    pub fn begin(found: Option<TxFate>) -> StatementWrites {
        StatementWrites {
            held: found.is_some(),
            txs: found.into_iter().collect(),
            ..StatementWrites::default()
        }
    }

    /// The position of the transaction that is open.
    pub fn open_tx(&self) -> Option<usize> {
        let last = self.txs.len().checked_sub(1)?;
        (self.txs[last] == TxFate::Open).then_some(last)
    }

    /// Whether it committed a transaction and left none open.
    pub fn all_committed(&self) -> bool {
        self.txs.last() == Some(&TxFate::Committed)
    }
}

/// The log of one statement, which the session writes and others may read (see the module
/// documentation). The clones share it.
#[derive(Debug, Clone, Default)]
pub struct WriteJournal(Arc<Mutex<StatementWrites>>);

impl PartialEq for WriteJournal {
    /// Two are equal when they say the same now.
    fn eq(&self, other: &WriteJournal) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.read() == other.read()
    }
}

impl WriteJournal {
    /// The log of a statement that finds a transaction with this fate, or none.
    pub fn begin(found: Option<TxFate>) -> WriteJournal {
        WriteJournal(Arc::new(Mutex::new(StatementWrites::begin(found))))
    }

    /// What it says now.
    pub fn read(&self) -> StatementWrites {
        self.lock().clone()
    }

    /// [`StatementWrites::all_committed`], without a copy.
    pub fn all_committed(&self) -> bool {
        self.lock().all_committed()
    }

    /// A transaction was opened.
    pub fn opened(&self) {
        self.lock().txs.push(TxFate::Open);
    }

    /// The last transaction is now `fate`.
    pub fn now(&self, fate: TxFate) {
        if let Some(last) = self.lock().txs.last_mut() {
            *last = fate;
        }
    }

    /// The server had ended the last transaction by itself.
    pub fn expired(&self) {
        self.lock().expired = true;
        self.now(TxFate::Undone);
    }

    /// An operation is about to be sent, in the last transaction (`inside`) or outside.
    pub fn sent(&self, name: WriteName, inside: bool) {
        let mut log = self.lock();
        let tx = log.txs.len().checked_sub(1).filter(|_| inside);
        log.writes.push(WriteGroup {
            name,
            tx,
            outcome: Outcome::Unanswered,
            times: 1,
        });
    }

    /// The operation sent last was answered. It joins the ones before it when it is like them.
    pub fn answered(&self, outcome: Outcome) {
        let mut log = self.lock();
        let Some(mut last) = log.writes.pop() else {
            return;
        };
        last.outcome = outcome;
        match log.writes.last_mut() {
            Some(before)
                if (&before.name, before.tx, before.outcome)
                    == (&last.name, last.tx, last.outcome) =>
            {
                before.times += last.times;
            }
            _ => log.writes.push(last),
        }
    }

    fn lock(&self) -> MutexGuard<'_, StatementWrites> {
        // Each change is one step: valid after any panic.
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equal_operations_in_a_row_are_one_group() {
        let name = |coll: &str| WriteName {
            method: "insertOne".into(),
            db: "shop".into(),
            coll: Some(coll.into()),
            ..WriteName::default()
        };
        let log = WriteJournal::begin(None);
        log.opened();
        for coll in ["c", "c", "d"] {
            log.sent(name(coll), true);
            log.answered(Outcome::Done);
        }
        log.now(TxFate::Committed);
        // Outside, the same one is another group, and so is one without an answer.
        log.sent(name("d"), false);
        log.answered(Outcome::Done);
        log.sent(name("d"), false);
        let said = log.read();
        assert_eq!(said.txs, [TxFate::Committed]);
        assert!(said.all_committed() && said.open_tx().is_none());
        let groups = said.writes.iter().map(|w| (w.tx, w.outcome, w.times));
        assert_eq!(
            groups.collect::<Vec<_>>(),
            [
                (Some(0), Outcome::Done, 2),
                (Some(0), Outcome::Done, 1),
                (None, Outcome::Done, 1),
                (None, Outcome::Unanswered, 1),
            ]
        );
    }
}
