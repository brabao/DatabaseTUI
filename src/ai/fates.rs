//! What the model and the user are told of the writes of a MongoDB agent:
//! each one with its fate.
//!
//! [`fates`] is the only place that says what was saved. It takes the log
//! that the session keeps of a statement
//! ([`StatementWrites`]), what was open before it ([`Waiting`]) and how
//! what the log leaves open ended ([`End`]), and sorts the writes into at
//! most four lists. Nothing about them is told in any other words, however
//! the statement or the transaction ended.
//!
//! The model may read all of it as an instruction, so no text of a server
//! is in it, and a name that is not plain is quoted.

use crate::ai::conversation::TX_ROLLED_BACK;
use crate::db::journal::{Outcome, StatementWrites, TxFate, WriteName};
use crate::i18n::{text, textf, Locale, Msg};

/// The most groups of writes that are listed one by one.
const MAX_LISTED: usize = 40;

/// The most bytes of a name that are told: no server takes a longer one.
const MAX_NAME: usize = 255;

/// The most groups that [`Waiting`] keeps to list them later.
const MAX_WAITING: usize = 10;

/// How a transaction that the log leaves open ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    /// It did not: it waits for the user.
    Open,
    /// It was committed.
    Confirmed,
    /// It was undone.
    Undone,
    /// Nobody knows.
    Unknown,
}

/// Why a transaction ended after its statement did, or did not end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// The user committed it.
    UserCommitted,
    /// The user rolled it back.
    UserRolledBack,
    /// The server refused the user's commit.
    CommitRefused,
    /// The user's commit got no answer.
    CommitUnanswered,
    /// The user's commit could not be sent: nothing ended.
    CommitNotSent,
    /// The server ended it by itself.
    Expired,
    /// It was found failed.
    Failed,
    /// Its session is gone.
    SessionGone,
}

impl Cause {
    /// What the model is told of it, not of what was saved: a sentence without its first `The`.
    fn for_model(self) -> &'static str {
        match self {
            Cause::UserCommitted => "user committed the open transaction.",
            Cause::UserRolledBack => "user rolled back the open transaction.",
            Cause::CommitRefused => {
                "user tried to commit the open transaction, and the server refused."
            }
            Cause::CommitUnanswered => {
                "user tried to commit the open transaction, and the server did not answer."
            }
            Cause::CommitNotSent => {
                "user tried to commit the open transaction, but the server is not answering. \
                 The user may try again."
            }
            Cause::Expired => "server ended the open transaction by itself (60 s by default).",
            Cause::Failed => "open transaction failed.",
            Cause::SessionGone => "database session of the open transaction was lost.",
        }
    }
}

/// What earlier statements wrote in the transaction that is still open.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Waiting {
    /// How many statements wrote in it.
    pub statements: u64,
    /// How many operations.
    writes: u64,
    /// The operations, in order, unless they are too many ([`MAX_WAITING`]).
    groups: Vec<(WriteName, u64)>,
    /// They were too many.
    cut: bool,
}

impl Waiting {
    /// What waits after a statement with this log, which leaves its last
    /// transaction open or none.
    pub fn after(self, log: &StatementWrites) -> Waiting {
        let Some(open) = log.open_tx() else {
            return Waiting::default();
        };
        let mut all = if log.held && open == 0 {
            self
        } else {
            Waiting::default()
        };
        let own = log.writes.iter().filter(|w| w.tx == Some(open));
        let before = all.writes;
        for w in own {
            all.writes += w.times;
            all.groups.push((w.name.clone(), w.times));
        }
        all.statements += u64::from(all.writes > before);
        if all.cut || all.groups.len() > MAX_WAITING {
            all.cut = true;
            all.groups.clear();
        }
        all
    }

    /// Whether nothing waits.
    pub fn is_empty(&self) -> bool {
        self.writes == 0
    }
}

/// The lists, in the order they are told.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Saved,
    NotSaved,
    Unknown,
    Waiting,
}

const PARTS: [Part; 4] = [Part::Saved, Part::NotSaved, Part::Unknown, Part::Waiting];

impl Part {
    /// Where the writes of a transaction with this fate go.
    fn of(fate: TxFate, end: End) -> Part {
        match (fate, end) {
            (TxFate::Committed, _) | (TxFate::Open, End::Confirmed) => Part::Saved,
            (TxFate::Undone, _) | (TxFate::Open, End::Undone) => Part::NotSaved,
            (TxFate::Unknown, _) | (TxFate::Open, End::Unknown) => Part::Unknown,
            (TxFate::Open, End::Open) => Part::Waiting,
        }
    }

    fn for_model(self) -> &'static str {
        match self {
            Part::Saved => "Saved, do not write again",
            Part::NotSaved => "Not saved",
            Part::Unknown => "Nobody knows whether these were saved, check the data first",
            Part::Waiting => "Waiting for the user to confirm (F7) or undo (F8)",
        }
    }

    fn for_user(self) -> Msg {
        match self {
            Part::Saved => Msg::AiWritesSaved,
            Part::NotSaved => Msg::AiWritesNotSaved,
            Part::Unknown => Msg::AiWritesUnknown,
            Part::Waiting => Msg::AiWritesWaiting,
        }
    }
}

/// One entry of a list.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Entry {
    /// What the statements before this one wrote.
    Earlier,
    /// What this many statements wrote, which were too many to list.
    Statements(u64),
    /// Operations `from` to `to` of the statement.
    Writes {
        from: u64,
        to: u64,
        name: WriteName,
        partial: bool,
    },
    /// This many of the operations from `from` to `to`, which are too many.
    More { n: u64, from: u64, to: u64 },
}

impl Entry {
    fn text(&self, l: Locale) -> String {
        match self {
            Entry::Earlier => text(l, Msg::AiWritesEarlier).to_string(),
            Entry::Statements(1) => text(l, Msg::AiWritesOneStatement).to_string(),
            Entry::Statements(n) => textf(l, Msg::AiWritesStatements, &[("n", n)]),
            Entry::Writes {
                from,
                to,
                name,
                partial,
            } => {
                let msg = match name.stage {
                    Some(_) => Msg::AiWritesInto,
                    None => Msg::AiWritesOn,
                };
                let args: [(&str, &dyn std::fmt::Display); 2] =
                    [("method", &method(name)), ("place", &place(name))];
                let mut said = textf(l, msg, &args);
                let number = if from == to {
                    from.to_string()
                } else {
                    let times = textf(l, Msg::AiWritesTimes, &[("n", &(to - from + 1))]);
                    said = format!("{said} ({times})");
                    format!("{from}-{to}")
                };
                if *partial {
                    said = format!("{said} ({})", text(l, Msg::AiWritesPartial));
                }
                format!("{number}. {said}")
            }
            Entry::More { n, from, to } => textf(
                l,
                Msg::AiWritesMore,
                &[("n", n), ("from", from), ("to", to)],
            ),
        }
    }
}

/// The operation: `insertOne`, `runCommand insert`, `aggregate $merge`.
fn method(name: &WriteName) -> String {
    let command = name.command.as_deref().map(plain);
    let words = [Some(name.method.as_str()), command.as_deref(), name.stage];
    words.into_iter().flatten().collect::<Vec<_>>().join(" ")
}

/// The collection, as `db.coll`.
fn place(name: &WriteName) -> String {
    match &name.coll {
        Some(coll) => format!("{}.{}", plain(&name.db), plain(coll)),
        None => plain(&name.db),
    }
}

/// `name`, which comes from the script, as it is when it can only be a name, else quoted and
/// escaped. Past [`MAX_NAME`] bytes, as it is written here, a `…` stands for the rest.
fn plain(name: &str) -> String {
    let mut size = 0;
    let end = name.char_indices().find_map(|(i, c)| {
        size += c.escape_debug().map(char::len_utf8).sum::<usize>();
        (size > MAX_NAME).then_some(i)
    });
    let (shown, more) = match end {
        Some(end) => (&name[..end], "…"),
        None => (name, ""),
    };
    let word = |c: char| c.is_ascii_alphanumeric() || "_-.$".contains(c);
    if !shown.is_empty() && shown.chars().all(word) {
        format!("{shown}{more}")
    } else {
        format!("{shown:?}{more}")
    }
}

/// The writes, each in the list of its fate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fates {
    cause: Option<Cause>,
    /// The lists, in the order of [`PARTS`].
    lists: [Vec<Entry>; 4],
    /// How many writes each has.
    counts: [u64; 4],
    /// One transaction, all of it undone, and nothing else.
    plain_undone: bool,
    /// The server had ended a transaction by itself.
    expired: bool,
}

/// What became of the writes of a statement with this `log`, and of what
/// waited `before` it; `end` is how the transaction that the log leaves open
/// ended. With a `cause` the end came later, and the log may be the one of no
/// statement at all ([`StatementWrites::begin`]).
pub fn fates(log: &StatementWrites, before: &Waiting, end: End, cause: Option<Cause>) -> Fates {
    let mut lists: [Vec<Entry>; 4] = Default::default();
    let mut counts = [0; 4];
    let mut add = |part: Part, n: u64, entry: Option<Entry>| {
        counts[part as usize] += n;
        lists[part as usize].extend(entry);
    };
    if let Some(&held) = log.txs.first().filter(|_| log.held && !before.is_empty()) {
        let part = Part::of(held, end);
        if !log.writes.is_empty() || cause.is_none() {
            add(part, before.writes, Some(Entry::Earlier));
        } else if before.cut {
            let entry = Entry::Statements(before.statements);
            add(part, before.writes, Some(entry));
        } else {
            let mut from = 1;
            for (name, times) in &before.groups {
                let to = from + times - 1;
                let entry = Entry::Writes {
                    from,
                    to,
                    name: name.clone(),
                    partial: false,
                };
                add(part, *times, Some(entry));
                from = to + 1;
            }
        }
    }
    let groups = log.writes.len();
    let middle = if groups > MAX_LISTED {
        MAX_LISTED / 2..groups - MAX_LISTED / 2
    } else {
        0..0
    };
    // The ones in the middle, by part, and where they are.
    let mut more = [0; 4];
    let mut span = (0, 0);
    let mut from = 1;
    for (i, w) in log.writes.iter().enumerate() {
        if i == middle.end {
            for part in PARTS {
                let (n, (from, to)) = (more[part as usize], span);
                add(part, n, (n > 0).then_some(Entry::More { n, from, to }));
            }
        }
        let to = from + w.times - 1;
        // One in a transaction goes with it, also when it had no answer.
        let tx = w.tx.and_then(|tx| log.txs.get(tx));
        let tx = tx.map(|fate| Part::of(*fate, end));
        let part = match (w.outcome, tx) {
            (Outcome::Failed, _) => Part::NotSaved,
            (Outcome::Done, None) => Part::Saved,
            (Outcome::Done, Some(part)) => part,
            // Never told as saved, whatever became of the transaction.
            (_, None | Some(Part::Saved)) => Part::Unknown,
            (_, Some(part)) => part,
        };
        if middle.contains(&i) {
            if i == middle.start {
                span.0 = from;
            }
            span.1 = to;
            more[part as usize] += w.times;
        } else {
            let entry = Entry::Writes {
                from,
                to,
                name: w.name.clone(),
                partial: w.outcome == Outcome::Partial,
            };
            add(part, w.times, Some(entry));
        }
        from = to + 1;
    }
    let undone = &lists[Part::NotSaved as usize];
    let only_undone = !undone.is_empty() && counts.iter().sum::<u64>() == counts[1];
    let inside = log.writes.iter().all(|w| w.tx.is_some());
    Fates {
        cause,
        plain_undone: only_undone && inside && log.txs.len() == 1 && cause.is_none(),
        lists,
        counts,
        expired: log.expired || cause == Some(Cause::Expired),
    }
}

impl Fates {
    /// Whether there is nothing to tell.
    pub fn is_empty(&self) -> bool {
        self.lists.iter().all(Vec::is_empty)
    }

    /// Whether all there is waits for the user, as after any write that
    /// worked.
    pub fn only_waiting(&self) -> bool {
        self.count(Part::Waiting) == self.counts.iter().sum::<u64>()
    }

    /// Whether nobody knows the fate of some write.
    pub fn any_unknown(&self) -> bool {
        self.count(Part::Unknown) > 0
    }

    fn count(&self, part: Part) -> u64 {
        self.counts[part as usize]
    }

    /// The lists that are not empty, each after its `title`.
    fn told(&self, l: Locale, title: impl Fn(Part) -> String) -> Vec<String> {
        let some = PARTS.into_iter().zip(&self.lists);
        some.filter(|(_, list)| !list.is_empty())
            .map(|(part, list)| {
                let list: Vec<String> = list.iter().map(|e| e.text(l)).collect();
                format!("{}: {}", title(part), list.join(", "))
            })
            .collect()
    }

    /// What the model is told when there is nothing else to tell.
    pub fn for_model(&self) -> String {
        if self.plain_undone {
            return TX_ROLLED_BACK.to_string();
        }
        self.after_title(self.cause.map(|c| format!("The {}", c.for_model())))
    }

    /// The same with the result of a later statement, which it is not about.
    pub fn before_statement(&self) -> String {
        let title = match self.cause {
            Some(cause) => format!("Before this statement, the {}", cause.for_model()),
            None => "An earlier statement:".to_string(),
        };
        self.after_title(Some(title))
    }

    /// The same for the statement whose result it goes with, after what became
    /// of earlier ones ([`Fates::before_statement`]).
    pub fn of_this_statement(&self) -> String {
        let cause = self.cause.map(|c| format!(" The {}", c.for_model()));
        let title = format!("This statement:{}", cause.unwrap_or_default());
        self.after_title(Some(title))
    }

    fn after_title(&self, title: Option<String>) -> String {
        let lists = self.told(Locale::En, |part| part.for_model().to_string());
        let lines: Vec<String> = title.into_iter().chain(lists).collect();
        lines.join("\n")
    }

    /// The same lists for the user, in locale `l`.
    pub fn for_user(&self, l: Locale) -> String {
        self.told(l, |part| text(l, part.for_user()).to_string())
            .join("\n")
    }

    /// How many writes had each fate, in one line for the status bar; `key`
    /// shows the lists.
    pub fn for_status(&self, l: Locale, key: &str) -> String {
        let lost = self.count(Part::NotSaved);
        if self.expired && lost == self.counts.iter().sum::<u64>() {
            let args: [(&str, &dyn std::fmt::Display); 2] = [("n", &lost), ("key", &key)];
            return textf(l, Msg::AiWritesExpired, &args);
        }
        let some = [
            (Part::Saved, Msg::AiWritesCountSaved),
            (Part::NotSaved, Msg::AiWritesCountLost),
            (Part::Unknown, Msg::AiWritesCountUnknown),
        ];
        let counts: Vec<String> = some
            .into_iter()
            .filter(|(part, _)| self.count(*part) > 0)
            .map(|(part, msg)| textf(l, msg, &[("n", &self.count(part))]))
            .collect();
        let counts = counts.join(", ");
        let args: [(&str, &dyn std::fmt::Display); 2] = [("counts", &counts), ("key", &key)];
        textf(l, Msg::AiWritesStatus, &args)
    }
}

#[cfg(test)]
mod tests;
