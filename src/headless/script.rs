//! Running a MongoDB script: its statements in order on one session, in one
//! transaction where the server has them, and what a script that failed
//! left on the server.

use std::future::Future;
use std::pin::Pin;

use tokio::time::Instant;

use super::access::no_statement;
use super::run::{run_one, Collector, QueryOutcome, Stop, STOP_GRACE};
use super::{CliError, ErrorCode};
use crate::db::mongo::engine::Log;
use crate::db::types::{DriverKind, ExecSummary, TxMode, WriteCounts};
use crate::db::{DbError, Session};
use crate::i18n::{tr, trf, Msg};
use crate::mongo::split_statements;

/// Runs MongoDB script `script` on `session`, the result being the last
/// statement's: each statement [`split_statements`] finds, in order, in a
/// context fresh at the start and reset again at the end (whatever
/// happened). A statement before the last has its log kept and its result
/// dropped at the first column or row (the session then stops reading and
/// closes its cursor); the last one's result is the outcome, within
/// `limit`. The log of all the statements is kept up to
/// [`LOG_LIMIT`](crate::db::mongo::engine::LOG_LIMIT) bytes. The first
/// failing statement stops the script: its error says where in the script
/// it failed when the database said where in the statement, and carries
/// the log so far. The deadline and the interrupt hold for the whole
/// script, its commit included.
///
/// With `write` the script runs in one transaction where the server has
/// them, committed at its end; whatever else happens, a rollback is waited
/// for (up to [`STOP_GRACE`]): dropping the session would leave the
/// transaction, and its locks, to the server's own limit of 60 s. What ran
/// outside the transaction stays, and [`QueryOutcome::atomic`] or
/// [`CliError::atomic`] and [`say_what_stayed`] tell.
pub(super) async fn run_script(
    session: &mut dyn Session,
    script: &str,
    write: bool,
    limit: Option<usize>,
    deadline: Instant,
    interrupt: impl Future<Output = ()>,
) -> Result<QueryOutcome, CliError> {
    let ranges = split_statements(script);
    let Some(last) = ranges.len().checked_sub(1) else {
        return Err(no_statement());
    };
    tokio::pin!(interrupt);
    session.reset_context();
    let mut log = Log::default();
    let mut result = Err(no_statement());
    let mut held = Vec::new();
    let mut cancel_pending = false;
    let begun = if write {
        begin_script(session, deadline, interrupt.as_mut()).await
    } else {
        Ok(())
    };
    let started = Instant::now();
    let mut ended = started;
    match begun {
        Err(e) => result = Err(e),
        Ok(()) => {
            for (i, r) in ranges.iter().enumerate() {
                let mut collect = Collector::new(limit, i == last, &mut log);
                let summary = run_one(
                    session,
                    DriverKind::Mongodb,
                    &script[r.clone()],
                    !write,
                    &mut collect,
                    deadline,
                    interrupt.as_mut(),
                    |e| script_error(e, script, r.start),
                )
                .await;
                if summary.is_ok() {
                    collect.release();
                }
                cancel_pending = collect.cancel_pending;
                ended = collect.ended;
                let last_lines = collect.held;
                result = summary
                    .map(|summary| (collect.columns, collect.rows, collect.truncated, summary));
                if result.is_err() {
                    held = last_lines;
                    break;
                }
            }
        }
    }
    let elapsed = ended.duration_since(started);
    if write {
        // The interrupt is polled again only if it has not fired: then the result is an error.
        if result.is_ok() {
            if let Err(e) = commit_script(session, deadline, interrupt.as_mut()).await {
                result = Err(e);
            }
        }
        if result.is_err() {
            let _ = tokio::time::timeout(STOP_GRACE, session.rollback()).await;
        }
    }
    // After the rollback, and before the reset clears them.
    let counts = session.write_counts();
    session.reset_context();
    let atomic = atomic(&counts, result.is_ok());
    for line in held {
        let sessions = if is_partial_line(&line) {
            counts.may_be_partial
        } else {
            stays(&counts)
        };
        // One that says what did not happen is the script's own.
        if !sessions {
            log.push(line);
        }
    }
    let mut log = log.into_lines();
    match result {
        Ok((columns, rows, truncated, last)) => Ok(QueryOutcome {
            columns,
            rows,
            truncated,
            summary: if counts.done > 0 {
                ExecSummary {
                    kind: counts.kind.unwrap_or(last.kind),
                    rows_affected: counts.affected,
                    ..last
                }
            } else {
                last
            },
            elapsed,
            implicit_commit: false,
            log,
            atomic,
            cancel_pending,
        }),
        Err(e) => {
            let e = say_what_stayed(e, &counts, &mut log);
            let sent = counts.kind.filter(|_| counts.started > 0);
            let e = e.with_log(log).with_atomic(atomic).with_kind(sent);
            let e = e.with_stayed(may_have_stayed(&counts));
            Err(e.with_cancel_pending(cancel_pending))
        }
    }
}

/// Puts the script about to run on `session` in a transaction, if the
/// server has them.
async fn begin_script<I: Future<Output = ()>>(
    session: &mut dyn Session,
    deadline: Instant,
    interrupt: Pin<&mut I>,
) -> Result<(), CliError> {
    match until(session.set_tx_mode(TxMode::Manual), deadline, interrupt).await? {
        Ok(()) | Err(DbError::Unsupported(_)) => Ok(()),
        Err(e) => Err(CliError::from_db(e)),
    }
}

/// Commits what the script wrote. After an error the transaction may still
/// be open on the server: the caller rolls it back.
async fn commit_script<I: Future<Output = ()>>(
    session: &mut dyn Session,
    deadline: Instant,
    interrupt: Pin<&mut I>,
) -> Result<(), CliError> {
    until(session.commit(), deadline, interrupt)
        .await?
        .map_err(CliError::from_db)
}

/// Waits for `work` until `deadline` passes or `interrupt` fires.
async fn until<T, I: Future<Output = ()>>(
    work: impl Future<Output = T>,
    deadline: Instant,
    interrupt: Pin<&mut I>,
) -> Result<T, CliError> {
    tokio::select! {
        biased;
        _ = interrupt => Err(Stop::Interrupted.error()),
        _ = tokio::time::sleep_until(deadline) => Err(Stop::Timeout.error()),
        done = work => Ok(done),
    }
}

/// Whether a script that wrote `counts` was all or nothing: every write of
/// one that succeeded was in the transaction, and nothing of one that
/// failed stayed. `None` when it wrote nothing, or nobody knows what
/// became of a commit.
fn atomic(counts: &WriteCounts, succeeded: bool) -> Option<bool> {
    if counts.started == 0 || counts.commit_unknown {
        return None;
    }
    Some(counts.outside == 0 && (succeeded || counts.kept == 0))
}

/// Whether a script that wrote `counts` and failed left on the server
/// operations that were done, or one that got no answer.
fn stays(counts: &WriteCounts) -> bool {
    counts.kept > 0 || counts.in_flight()
}

/// Whether a script that wrote `counts` and failed left something on the server, or may have.
/// A commit without an answer counts only when there was something to commit.
fn may_have_stayed(counts: &WriteCounts) -> bool {
    let commit_unknown = counts.commit_unknown && counts.started > 0;
    stays(counts) || counts.may_be_partial || commit_unknown
}

/// Says what a failed script left on the server: in the error of one that
/// was stopped or whose commit has no known outcome, else in the last lines
/// of its log, even past the log's limit. The count is the script's, unlike
/// that of the line the session adds, which counts one statement and is
/// left out ([`Collector::held`]).
fn say_what_stayed(mut e: CliError, counts: &WriteCounts, log: &mut Vec<String>) -> CliError {
    let in_flight = counts.in_flight();
    let stopped = matches!(e.code, ErrorCode::Timeout | ErrorCode::Interrupted);
    if stays(counts) {
        let n = &[("n", &counts.kept as &dyn std::fmt::Display)];
        if stopped {
            let msg = if in_flight {
                Msg::MongoCancelledInFlight
            } else {
                Msg::MongoCancelledAfterWrites
            };
            e.message = format!("{} {}", e.message, trf(msg, n));
        } else {
            let msg = if in_flight {
                Msg::MongoWritesKeptInFlight
            } else {
                Msg::MongoWritesKept
            };
            log.push(trf(msg, n));
        }
    }
    if counts.may_be_partial {
        let partial = tr(Msg::MongoMayBePartial);
        if stopped {
            e.message = format!("{} {partial}", e.message);
        } else {
            log.push(partial.to_owned());
        }
    }
    let unknown = tr(Msg::MongoCommitUnknown);
    if counts.commit_unknown && counts.started > 0 && !e.message.contains(unknown) {
        e.message = format!("{} {unknown}", e.message);
    }
    e
}

/// Takes from the end of the `log` of a failed script the lines that say
/// what it left on the server ([`say_what_stayed`]): none, one or two.
pub(crate) fn take_what_stayed(log: &mut Vec<String>) -> Vec<String> {
    let partial = log.pop_if(|line| is_partial_line(line));
    let kept = log.pop_if(|line| is_kept_line(line));
    kept.into_iter().chain(partial).collect()
}

/// Whether `line` is the one a session ends a failed statement's log with
/// when a write may have changed some documents before it failed.
pub(super) fn is_partial_line(line: &str) -> bool {
    line == tr(Msg::MongoMayBePartial)
}

/// Whether `line` is the one a session ends a failed statement's log with
/// for what was written, whatever the count in it: nothing else stands
/// between its two ends.
pub(super) fn is_kept_line(line: &str) -> bool {
    [Msg::MongoWritesKept, Msg::MongoWritesKeptInFlight]
        .into_iter()
        .filter_map(|msg| tr(msg).split_once("{n}"))
        .any(|(before, after)| {
            let middle = line
                .strip_prefix(before)
                .and_then(|l| l.strip_suffix(after));
            middle.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
}

/// The error of a script's statement that starts at byte `start` of
/// `script`: with the line and column (1-based, the column in characters)
/// in the script of the position the database gave, a byte offset in the
/// statement.
fn script_error(e: DbError, script: &str, start: usize) -> CliError {
    let before = match &e {
        DbError::Query {
            position: Some(p), ..
        } => script.get(..start + p),
        _ => None,
    };
    let mut error = CliError::from_db(e);
    if let Some(before) = before {
        let line = before.matches('\n').count() + 1;
        let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
        error.message = format!("{} (line {line}, column {column})", error.message);
    }
    error
}

#[cfg(test)]
mod tests {
    use super::super::run::tests::{ctx, later, mongo_target, never, WRITE};
    use super::super::run::{connect, execute_on, run_query};
    use super::*;
    use crate::db::mongo::engine::LOG_LIMIT;
    use crate::db::testing::{register_fake_docs, FakeDocs, FakeDocsServer};
    use crate::db::types::{StatementKind, TxState, Value};
    use crate::headless::access::{decide_in, refused, Plan, WriteFlags};
    use crate::headless::error::{MONGO_USE_THE_APP, USE_ALLOW_PRODUCTION, USE_WRITE};
    use crate::i18n::{with_locale, Locale};
    use crate::lang::Language;
    use bson::{doc, Document};
    use std::time::Duration;

    /// Runs `script` read-only on a session of its own.
    async fn mongo_run(
        host: &str,
        script: &str,
        limit: Option<usize>,
    ) -> Result<QueryOutcome, CliError> {
        run_query(
            &mongo_target(host),
            None,
            &ctx(),
            script,
            Plan::ReadOnly,
            limit,
            Instant::now() + Duration::from_secs(10),
            never(),
        )
        .await
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_script_returns_the_last_result_and_the_whole_log() {
        register_fake_docs(FakeDocs::new("fake://run-script").collection(
            "loja",
            "c",
            vec![doc! {"_id": 1, "n": 2}],
        ));
        let o = mongo_run(
            "fake://run-script",
            "print('a'); var k = 1\nprint('b', k)\ndb.c.find()",
            None,
        )
        .await
        .unwrap();
        assert_eq!(o.log, ["a", "b 1"]);
        assert_eq!(
            o.columns
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            ["_id", "n"]
        );
        assert_eq!(o.rows, [vec![Value::Int(1), Value::Int(2)]]);
    }

    /// What a script makes of `db` is the database of the rest of the script, and of no other.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_script_that_changes_db_lists_that_database() {
        let docs = FakeDocs::new("fake://run-db")
            .collection("loja", "here", vec![])
            .collection("outro", "there", vec![]);
        register_fake_docs(docs);
        let first_cells = |o: QueryOutcome| -> Vec<Value> {
            let rows = o.rows.into_iter();
            rows.map(|mut row| row.swap_remove(0)).collect()
        };
        for (script, want) in [
            ("db = db.getSiblingDB('outro'); show collections", "there"),
            (
                "db = db.getSiblingDB('outro'); use loja; show collections",
                "here",
            ),
            ("show collections", "here"),
        ] {
            let o = mongo_run("fake://run-db", script, None).await.unwrap();
            assert_eq!(first_cells(o), [Value::Text(want.into())], "{script}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_an_earlier_cursor_is_dropped() {
        let docs: Vec<Document> = (0..5000).map(|i| doc! {"_id": i}).collect();
        let srv = register_fake_docs(
            FakeDocs::new("fake://run-drop")
                .collection("loja", "a", docs)
                .collection("loja", "b", vec![doc! {"_id": "b"}]),
        );
        let o = mongo_run(
            "fake://run-drop",
            "db.a.find(); print('x'); db.b.find()",
            None,
        )
        .await
        .unwrap();
        assert_eq!(o.log, ["x"]);
        assert_eq!(o.rows, [vec![Value::Text("b".into())]]);
        // The cursor on `a` was dropped after a few batches: reading it all is 50 batches of
        // 100. (`close loja.a` alone proves nothing: the fake records it on every drop.) A
        // few: the engine may peek one document, and one batch may be in flight at the drop.
        assert!(srv.batches("loja.a") < 10, "{}", srv.batches("loja.a"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_each_call_starts_a_fresh_context() {
        register_fake_docs(FakeDocs::new("fake://run-fresh"));
        // On one session (as the MCP's cache): `execute_on` twice.
        let mut s = connect(
            &mongo_target("fake://run-fresh"),
            None,
            &ctx(),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
        execute_on(
            s.as_mut(),
            DriverKind::Mongodb,
            "var x = 1; use outro",
            Plan::ReadOnly,
            None,
            later(),
            never(),
        )
        .await
        .unwrap();
        assert_eq!(
            s.current_database(),
            Some("loja"),
            "the end of a script resets too"
        );
        let e = execute_on(
            s.as_mut(),
            DriverKind::Mongodb,
            "x",
            Plan::ReadOnly,
            None,
            later(),
            never(),
        )
        .await
        .unwrap_err();
        assert!(e.message.contains("x is not defined"), "{e:?}");
        // The reset at the start alone: `y` is defined straight on the session, where
        // the next statement still sees it, and then `execute_on` does not.
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        s.execute("var y = 1", tx).await.unwrap();
        let (tx, _rx) = tokio::sync::mpsc::channel(16);
        s.execute("y", tx).await.unwrap();
        let e = execute_on(
            s.as_mut(),
            DriverKind::Mongodb,
            "y",
            Plan::ReadOnly,
            None,
            later(),
            never(),
        )
        .await
        .unwrap_err();
        assert!(e.message.contains("y is not defined"), "{e:?}");
    }

    /// Every route without permission; `mongo_refusals_have_the_sql_codes` has the ones with it.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_writes_are_refused_by_every_route() {
        let srv =
            register_fake_docs(FakeDocs::new("fake://run-writes").collection("loja", "c", vec![]));
        let e = mongo_run(
            "fake://run-writes",
            "print('before'); db.c.insertOne({a: 1})",
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::ReadOnly);
        assert_eq!(e.hint.as_deref(), Some(USE_WRITE));
        assert_eq!(e.log, ["before"]);
        assert_eq!(e.atomic, None);
        // The barrier's refusal cannot be caught (spec decision 31): `catch` never runs.
        let e = mongo_run(
            "fake://run-writes",
            "try { db.c.insertOne({}) } catch (err) { print('caught') }",
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::ReadOnly);
        assert_eq!(e.hint.as_deref(), Some(USE_WRITE));
        assert!(e.log.is_empty(), "{:?}", e.log);
        // Nor does a write plan write on a session opened read-only.
        let mut s = connect(
            &mongo_target("fake://run-writes"),
            None,
            &ctx(),
            Duration::from_secs(5),
            true,
        )
        .await
        .unwrap();
        let e = execute_on(
            s.as_mut(),
            DriverKind::Mongodb,
            "db.c.insertOne({})",
            WRITE,
            None,
            later(),
            never(),
        )
        .await
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::ReadOnly);
        // Nothing on the collection reached the server.
        assert!(
            srv.ops().iter().all(|op| !op.contains("loja.c")),
            "{:?}",
            srv.ops()
        );
    }

    /// `--write`.
    const FLAG: WriteFlags = WriteFlags {
        write: true,
        allow_production: false,
    };
    /// `--write --allow-production`.
    const BOTH: WriteFlags = WriteFlags {
        write: true,
        allow_production: true,
    };

    /// Runs `script` as the front ends do, with `flags`.
    async fn mongo_with(
        host: &str,
        production: bool,
        flags: WriteFlags,
        script: &str,
    ) -> Result<QueryOutcome, CliError> {
        let mut target = mongo_target(host);
        target.cfg.production = production;
        let plan = decide_in(Language::MongoShell, script, production, flags)?;
        run_query(&target, None, &ctx(), script, plan, None, later(), never())
            .await
            .map_err(|e| refused(e, production, flags))
    }

    /// Runs `script` with a write plan, within `limit`, `seconds` and `interrupt`.
    async fn mongo_write_until(
        host: &str,
        script: &str,
        limit: Option<usize>,
        seconds: u64,
        interrupt: impl Future<Output = ()>,
    ) -> Result<QueryOutcome, CliError> {
        run_query(
            &mongo_target(host),
            None,
            &ctx(),
            script,
            WRITE,
            limit,
            Instant::now() + Duration::from_secs(seconds),
            interrupt,
        )
        .await
    }

    /// Runs `script` with a write plan and all the time it needs.
    async fn mongo_write(host: &str, script: &str) -> Result<QueryOutcome, CliError> {
        mongo_write_until(host, script, None, 30, never()).await
    }

    /// Ends once `server` has `op` in its operations.
    async fn once(server: &FakeDocsServer, op: &str) {
        while !server.ops().iter().any(|o| o == op) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    fn server_error(message: &str) -> DbError {
        DbError::Query {
            message: message.into(),
            position: None,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_writes_commit_and_say_atomic() {
        let host = "fake://run-tx";
        let srv = register_fake_docs(FakeDocs::new(host).replica_set());
        let mut s = connect(
            &mongo_target(host),
            None,
            &ctx(),
            Duration::from_secs(5),
            false,
        )
        .await
        .unwrap();
        let o = execute_on(
            s.as_mut(),
            DriverKind::Mongodb,
            "db.c.insertMany([{_id: 1}, {_id: 2}])\ndb.c.deleteOne({_id: 1})",
            WRITE,
            None,
            later(),
            never(),
        )
        .await
        .unwrap();
        assert_eq!(o.atomic, Some(true));
        assert_eq!(o.summary.rows_affected, Some(3));
        assert_eq!(o.summary.kind, StatementKind::Delete, "the strongest");
        assert!(!o.implicit_commit);
        assert_eq!(o.log.len(), 2, "{:?}", o.log);
        assert!(o.log[0].contains("insertedIds"), "{:?}", o.log);
        assert!(o.log[1].contains("deletedCount"), "{:?}", o.log);
        assert_eq!(srv.docs("loja", "c"), [doc! {"_id": 2}]);
        let ops = ["begin", "insertMany loja.c", "deleteOne loja.c", "commit"];
        assert_eq!(srv.ops(), ops);
        // The session is left as new.
        assert_eq!(s.tx_state(), TxState::Idle);
        assert_eq!(s.write_counts(), WriteCounts::default());
    }

    /// The write is not the last statement: the summary is still of the whole script.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_the_summary_is_of_the_whole_script() {
        let host = "fake://run-tx-summary";
        register_fake_docs(FakeDocs::new(host).replica_set());
        let o = mongo_write(host, "db.c.insertOne({_id: 1})\ndb.c.find()")
            .await
            .unwrap();
        assert_eq!(o.rows, [vec![Value::Int(1)]], "it reads what it wrote");
        assert_eq!(o.summary.kind, StatementKind::Insert);
        assert_eq!(o.summary.rows_affected, Some(1));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_failure_undoes_the_script() {
        for (i, second) in ["db.c.insertOne({_id: 0})", "nope()"].iter().enumerate() {
            let host = format!("fake://run-tx-failure-{i}");
            let before = vec![doc! {"_id": 0}];
            let srv = register_fake_docs(FakeDocs::new(&host).replica_set().collection(
                "loja",
                "c",
                before.clone(),
            ));
            let e = mongo_write(&host, &format!("db.c.insertOne({{_id: 1}})\n{second}"))
                .await
                .unwrap_err();
            assert_eq!(e.code, ErrorCode::Database, "{second}: {e:?}");
            assert_eq!(e.atomic, Some(true), "{second}");
            assert_eq!(e.log.len(), 1, "nothing stayed, and nothing says so: {e:?}");
            assert_eq!(srv.docs("loja", "c"), before, "{second}");
            assert_eq!(srv.ops().last().unwrap(), "abort", "{second}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_caught_write_error_still_undoes_everything() {
        let host = "fake://run-tx-caught";
        let before = vec![doc! {"_id": 0}];
        let srv = register_fake_docs(FakeDocs::new(host).replica_set().collection(
            "loja",
            "c",
            before.clone(),
        ));
        for script in [
            "try { db.c.insertOne({_id: 0}) } catch (e) {}; db.c.insertOne({_id: 1})",
            // The failure is the last thing the script does: only the commit can say it.
            "db.c.insertOne({_id: 1})\ntry { db.c.insertOne({_id: 0}) } catch (e) {}",
        ] {
            let e = mongo_write(host, script).await.unwrap_err();
            assert_eq!(e.code, ErrorCode::Database, "{script}: {e:?}");
            assert!(e.message.contains("E11000"), "{script}: {e:?}");
            assert_eq!(e.atomic, Some(true), "{script}");
            assert_eq!(srv.docs("loja", "c"), before, "{script}");
        }
        assert!(!srv.ops().contains(&"commit".into()), "{:?}", srv.ops());
    }

    /// An `async` callback that fails with nobody to tell is a failure of the script.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_failure_nobody_waits_for_ends_the_script() {
        let script = "[1, 2, 3].forEach(async i => { db.c.insertOne({_id: i}); \
                      if (i == 2) throw new Error('bad row ' + i) })";
        let host = "fake://run-unhandled-tx";
        let srv = register_fake_docs(FakeDocs::new(host).replica_set());
        let e = mongo_write(host, script).await.unwrap_err();
        assert_eq!(e.code, ErrorCode::Database, "{e:?}");
        assert!(e.message.contains("bad row 2"), "{e:?}");
        assert_eq!(e.atomic, Some(true));
        assert_eq!(srv.docs("loja", "c"), Vec::<Document>::new());
        assert!(!srv.ops().contains(&"commit".into()), "{:?}", srv.ops());
        // A standalone keeps what was written, and the count says how much.
        let host = "fake://run-unhandled-alone";
        let srv =
            register_fake_docs(FakeDocs::new(host).collection("loja", "c", vec![doc! {"_id": 2}]));
        let script = "[1, 2, 3].forEach(async i => { await null; db.c.insertOne({_id: i}) })";
        let e = mongo_write(host, script).await.unwrap_err();
        assert!(e.message.contains("E11000"), "{e:?}");
        assert_eq!(e.atomic, Some(false));
        assert_eq!(e.log, [trf(Msg::MongoWritesKept, &[("n", &2)])]);
        assert_eq!(srv.docs("loja", "c").len(), 3);
        // The next script starts clean, and a handled failure is none.
        let script = "Promise.allSettled([4, 2].map(async i => db.c.insertOne({_id: i})))\n\
                      db.c.countDocuments({})";
        let o = mongo_write(host, script).await.unwrap();
        assert_eq!(o.rows, [[Value::Int(4)]]);
        // A script that only reads too.
        let e = mongo_run(host, "(async () => { nope() })(); 1", None)
            .await
            .unwrap_err();
        assert!(e.message.contains("nope"), "{e:?}");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_standalone_says_not_atomic() {
        let host = "fake://run-alone";
        let srv = register_fake_docs(FakeDocs::new(host));
        let o = mongo_write(host, "db.c.insertOne({_id: 1})").await.unwrap();
        assert_eq!(o.atomic, Some(false));
        assert_eq!(o.summary.rows_affected, Some(1));
        let e = mongo_write(host, "db.c.insertOne({_id: 2})\nnope()")
            .await
            .unwrap_err();
        assert_eq!(e.atomic, Some(false));
        assert!(e.may_have_stayed());
        assert_eq!(srv.docs("loja", "c"), [doc! {"_id": 1}, doc! {"_id": 2}]);
        // One write that failed left nothing, though it was in no transaction.
        let e = mongo_write(host, "db.c.insertOne({_id: 1})")
            .await
            .unwrap_err();
        assert_eq!(e.atomic, Some(false));
        assert!(!e.may_have_stayed());
    }

    /// Only what stayed, or may have, makes an error say so: the history and the CLI go by it.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_an_error_says_whether_anything_may_have_stayed() {
        let boom = || server_error("boom");
        let lost = DbError::ConnectionLost("gone".into());
        for (i, (script, replica, stayed)) in [
            // Refused before it changed anything.
            ("db.f.insertOne({})", false, false),
            ("db.f.insertOne({})", true, false),
            ("db.c.insertOne({}); db.f.insertOne({})", true, false),
            ("db.c.insertOne({}); db.f.insertOne({})", false, true),
            ("db.c.insertOne({}); db.x.drop(); nope()", true, true),
            // It may have changed some documents.
            ("db.f.updateMany({}, {$set: {a: 1}})", false, true),
            ("db.f.updateMany({}, {$set: {a: 1}})", true, false),
            // It got no answer.
            ("db.gone.insertOne({})", false, true),
            ("db.c.find(); nope()", true, false),
        ]
        .into_iter()
        .enumerate()
        {
            let host = format!("fake://run-stayed-{i}");
            let mut docs = FakeDocs::new(&host)
                .fail_write("loja", "f", 1, boom())
                .fail_write("loja", "gone", 1, lost.clone());
            if replica {
                docs = docs.replica_set();
            }
            register_fake_docs(docs);
            let e = mongo_write(&host, script).await.unwrap_err();
            assert_eq!(e.may_have_stayed(), stayed, "{script} {replica}: {e:?}");
        }
        // A commit without an answer, of a script that wrote and of one that did not.
        for (script, stayed) in [("db.c.insertOne({})", true), ("db.c.findOne()", false)] {
            let host = format!("fake://run-stayed-commit-{stayed}");
            register_fake_docs(FakeDocs::new(&host).replica_set().lose_commit(1));
            let e = mongo_write(&host, script).await.unwrap_err();
            assert_eq!(e.may_have_stayed(), stayed, "{script}: {e:?}");
        }
    }

    /// An explain is in no transaction, and is no write that another one would have to undo.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_an_explain_opens_no_transaction() {
        for replica in [true, false] {
            let host = format!("fake://run-explain-{replica}");
            let docs = FakeDocs::new(&host);
            let docs = if replica { docs.replica_set() } else { docs };
            let srv = register_fake_docs(docs);
            let o = mongo_write(&host, "db.c.find().explain()").await.unwrap();
            assert_eq!((o.atomic, o.rows.len()), (None, 1));
            assert_eq!(srv.ops(), ["command loja explain"]);
            let e = mongo_write(&host, "db.c.find().explain(); nope()")
                .await
                .unwrap_err();
            assert_eq!((e.atomic, e.may_have_stayed()), (None, false));
        }
        // With what else the script does in one, it is still outside.
        let host = "fake://run-explain-write";
        let srv = register_fake_docs(FakeDocs::new(host).replica_set());
        let js = "db.c.insertOne({_id: 1}); db.c.find().explain(); db.c.insertOne({_id: 2})";
        let o = mongo_write(host, js).await.unwrap();
        assert_eq!(o.atomic, Some(true));
        assert_eq!(srv.docs("loja", "c").len(), 2);
    }

    /// The time reported is the one of the query, not of the cancel of what it left unread.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_the_wait_for_a_cancel_is_not_in_the_time() {
        let host = "fake://run-cut-time";
        let docs = (0..5000).map(|i| doc! {"_id": i}).collect();
        let fake = FakeDocs::new(host).collection("loja", "c", docs);
        register_fake_docs(fake.kill_ops_after("never"));
        let started = Instant::now();
        let o = run_query(
            &mongo_target(host),
            None,
            &ctx(),
            "db.c.find()",
            Plan::ReadOnly,
            Some(1),
            started + Duration::from_secs(3),
            never(),
        )
        .await
        .unwrap();
        assert!(o.truncated && o.cancel_pending);
        assert!(started.elapsed() >= Duration::from_secs(3));
        assert!(o.elapsed < Duration::from_secs(2), "{:?}", o.elapsed);
    }

    /// What stays counts the whole script, and is the last line of the log even when the
    /// log is full.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_an_error_says_what_stayed() {
        let host = "fake://run-kept";
        let lost = DbError::ConnectionLost("gone".into());
        register_fake_docs(
            FakeDocs::new(host)
                .fail_write("loja", "gone", 2, lost.clone())
                .fail_write("loja", "gone", 4, lost),
        );
        let kept = |msg, n: u64| trf(msg, &[("n", &n)]);
        // The engine's log is full; it is a few bytes short of it; the script's log is full
        // and the statement's is not.
        let full = format!("print('x'.repeat({}))", 2 * LOG_LIMIT);
        let nearly = format!("print('x'.repeat({}))", LOG_LIMIT - 10);
        for (script, msg, n) in [
            ("db.a.insertOne({}); nope()".into(), Msg::MongoWritesKept, 1),
            ("db.a.insertOne({})\nnope()".into(), Msg::MongoWritesKept, 1),
            (
                "db.a.insertOne({})\n{ db.a.insertOne({}); nope() }".into(),
                Msg::MongoWritesKept,
                2,
            ),
            (
                format!("{{ {full}; db.a.insertOne({{}}); nope() }}"),
                Msg::MongoWritesKept,
                1,
            ),
            (
                format!("{{ {nearly}; db.a.insertOne({{}}); nope() }}"),
                Msg::MongoWritesKept,
                1,
            ),
            (
                format!("{nearly}\n{nearly}\n{{ db.a.insertOne({{}}); nope() }}"),
                Msg::MongoWritesKept,
                1,
            ),
            (
                "{ db.gone.insertOne({}); db.gone.insertOne({}) }".into(),
                Msg::MongoWritesKeptInFlight,
                1,
            ),
            (
                format!("{{ {full}; db.gone.insertOne({{}}); db.gone.insertOne({{}}) }}"),
                Msg::MongoWritesKeptInFlight,
                1,
            ),
        ] {
            let short: String = script.chars().take(80).collect();
            let e = mongo_write(host, &script).await.unwrap_err();
            assert_eq!(e.log.last(), Some(&kept(msg, n)), "{short}");
            // Said once.
            let said = |line: &&String| (0..3).any(|n| **line == kept(msg, n));
            assert_eq!(e.log.iter().filter(said).count(), 1, "{short}");
            assert_eq!(e.atomic, Some(false), "{short}");
        }
        // The log has room for the start of the line only, and then for the count in it too.
        for room in [10, kept(Msg::MongoWritesKept, 1).len() - 5] {
            let script = format!(
                "var r = db.a.insertOne({{}})\nprint('x'.repeat({}))\n\
                 {{ db.a.insertOne({{}}); nope() }}",
                LOG_LIMIT - room
            );
            let e = mongo_write(host, &script).await.unwrap_err();
            let lines: Vec<&str> = e.log.iter().map(|l| l.trim_start_matches('x')).collect();
            assert_eq!(
                lines,
                ["", &kept(Msg::MongoWritesKept, 2)],
                "room for {room}"
            );
        }
        // A script that prints such a line keeps it.
        let line = kept(Msg::MongoWritesKept, 7);
        for rest in ["", "; print('b')", "; nope()"] {
            let script = format!("print({line:?}){rest}");
            let log = match mongo_write(host, &script).await {
                Ok(o) => o.log,
                Err(e) => e.log,
            };
            assert_eq!(log.first(), Some(&line), "{rest}");
        }
        // Nothing written, nothing said.
        let e = mongo_write(host, "print('a'); nope()").await.unwrap_err();
        assert_eq!((e.log, e.atomic), (vec!["a".into()], None));
    }

    /// A write to many documents that failed may have changed some: the log says so in one
    /// more line, after the count, and keeps both when it is full.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_failed_write_to_many_documents_is_said() {
        let count = |n: u64| trf(Msg::MongoWritesKept, &[("n", &n)]);
        let partial = || tr(Msg::MongoMayBePartial).to_owned();
        let full = format!("print('x'.repeat({}))", 2 * LOG_LIMIT);
        let update = "db.c.updateMany({}, {$set: {a: 1}})";
        for (i, (script, replica, want, atomic)) in [
            (update.to_owned(), false, vec![partial()], Some(false)),
            (
                format!("db.a.insertOne({{}})\n{update}"),
                false,
                vec![count(1), partial()],
                Some(false),
            ),
            (
                format!("{{ {full}; db.a.insertOne({{}}); {update} }}"),
                false,
                vec![count(1), partial()],
                Some(false),
            ),
            (
                format!("{{ {full}; {update} }}"),
                false,
                vec![partial()],
                Some(false),
            ),
            // The error came later, and not in the same statement.
            (
                format!("try {{ {update} }} catch (e) {{}}\nnope()"),
                false,
                vec![partial()],
                Some(false),
            ),
            // The script printed the same lines before.
            (
                format!("print({:?}); {update}", count(7)),
                false,
                vec![count(7), partial()],
                Some(false),
            ),
            (
                format!("print({:?}); {update}", partial()),
                false,
                vec![partial(), partial()],
                Some(false),
            ),
            (
                format!("print({:?}); nope()", partial()),
                false,
                vec![partial()],
                None,
            ),
            // In a transaction, all undone.
            (
                format!("db.a.insertOne({{}})\n{update}"),
                true,
                vec![],
                Some(true),
            ),
            (
                "db.a.insertOne({}); db.a.aggregate([{$merge: 'c'}])".into(),
                true,
                vec![count(1), partial()],
                Some(false),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let host = format!("fake://run-partial-{i}");
            let mut docs = FakeDocs::new(&host).fail_write("loja", "c", 1, server_error("boom"));
            if replica {
                docs = docs.replica_set();
            }
            register_fake_docs(docs);
            let short: String = script.chars().take(80).collect();
            let e = mongo_write(&host, &script).await.unwrap_err();
            let said = |line: &&String| is_kept_line(line) || is_partial_line(line);
            let said: Vec<_> = e.log.iter().filter(said).cloned().collect();
            assert_eq!(said, want, "{i}: {short}");
            assert!(e.log.ends_with(&want), "{i}: {short}");
            assert_eq!(e.atomic, atomic, "{i}: {short}");
        }
    }

    /// A stopped script has no such line in its log: its error says it.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_stopped_script_says_a_failed_write_to_many_documents() {
        let host = "fake://run-partial-stopped";
        let srv = register_fake_docs(
            FakeDocs::new(host)
                .fail_write("loja", "c", 1, server_error("boom"))
                .hold_write("loja", "held", 1),
        );
        let e = mongo_write_until(
            host,
            "try { db.c.deleteMany({}) } catch (e) {}; db.held.insertOne({})",
            None,
            30,
            once(&srv, "insertOne loja.held"),
        )
        .await
        .unwrap_err();
        assert_eq!(e.code, ErrorCode::Interrupted);
        let in_flight = trf(Msg::MongoCancelledInFlight, &[("n", &0)]);
        let partial = tr(Msg::MongoMayBePartial);
        assert!(
            e.message.ends_with(&format!("{in_flight} {partial}")),
            "{e:?}"
        );
        assert!(e.log.is_empty(), "{:?}", e.log);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_drop_in_a_script_is_not_atomic() {
        let host = "fake://run-drop-write";
        let srv = register_fake_docs(FakeDocs::new(host).replica_set().collection(
            "loja",
            "old",
            vec![doc! {"_id": 1}],
        ));
        let o = mongo_write(
            host,
            "db.c.insertOne({_id: 1})\ndb.old.drop()\ndb.c.insertOne({_id: 2})",
        )
        .await
        .unwrap();
        assert_eq!(o.atomic, Some(false));
        assert_eq!(o.summary.kind, StatementKind::Ddl);
        assert_eq!(o.summary.rows_affected, Some(2));
        // What the drop committed stays when the script fails later; the rest does not.
        let e = mongo_write(
            host,
            "db.c.insertOne({_id: 3}); db.old.drop(); db.c.insertOne({_id: 4}); nope()",
        )
        .await
        .unwrap_err();
        assert_eq!(e.atomic, Some(false));
        assert_eq!(
            e.log.last(),
            Some(&trf(Msg::MongoWritesKept, &[("n", &2)])),
            "the insert and the drop"
        );
        let ids: Vec<_> = srv.docs("loja", "c");
        assert_eq!(ids, [doc! {"_id": 1}, doc! {"_id": 2}, doc! {"_id": 3}]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_reading_script_has_no_atomic() {
        for replica in [true, false] {
            let host = format!("fake://run-reads-{replica}");
            let mut docs = FakeDocs::new(&host).collection("loja", "c", vec![doc! {"_id": 1}]);
            if replica {
                docs = docs.replica_set();
            }
            let srv = register_fake_docs(docs);
            let o = mongo_write(&host, "db.c.find()").await.unwrap();
            assert_eq!(o.atomic, None);
            assert_eq!(o.summary.kind, StatementKind::Select);
            assert_eq!(o.summary.rows_affected, None);
            assert_eq!(o.rows, [vec![Value::Int(1)]]);
            let e = mongo_write(&host, "db.c.findOne(); nope()")
                .await
                .unwrap_err();
            assert_eq!(e.atomic, None);
            // No transaction is left open.
            let count = |op: &str| srv.ops().iter().filter(|o| *o == op).count();
            assert_eq!(count("begin"), count("commit") + count("abort"));
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_timeout_rolls_back() {
        for (i, script) in [
            // The deadline passes in a write, in JavaScript, in the first operation.
            "db.c.insertOne({_id: 1})\ndb.held.insertOne({})",
            "db.c.insertOne({_id: 1})\nwhile (true) {}",
            "db.held.insertOne({})",
        ]
        .iter()
        .enumerate()
        {
            let host = format!("fake://run-tx-timeout-{i}");
            // The first rollback fails: reaching `abort` takes the one awaited and the one
            // the reset leaves behind.
            let srv = register_fake_docs(
                FakeDocs::new(&host)
                    .replica_set()
                    .hold_write("loja", "held", 1)
                    .fail_abort(server_error("no abort")),
            );
            let e = mongo_write_until(&host, script, None, 2, never())
                .await
                .unwrap_err();
            assert_eq!(e.code, ErrorCode::Timeout, "{script}: {e:?}");
            assert_eq!(e.message, "Timed out.", "{script}: nothing stayed");
            assert_eq!(e.atomic, Some(true), "{script}");
            assert!(srv.docs("loja", "c").is_empty(), "{script}");
            tokio::time::timeout(Duration::from_secs(5), once(&srv, "abort"))
                .await
                .unwrap_or_else(|_| panic!("{script}: {:?}", srv.ops()));
            assert!(!srv.ops().contains(&"commit".into()), "{script}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_an_interrupt_rolls_back() {
        let host = "fake://run-tx-interrupt";
        let srv = register_fake_docs(
            FakeDocs::new(host)
                .replica_set()
                .hold_write("loja", "held", 1),
        );
        let script = "db.c.insertOne({_id: 1})\ndb.held.insertOne({})";
        let held = once(&srv, "insertOne loja.held");
        let e = mongo_write_until(host, script, None, 30, held)
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Interrupted);
        assert_eq!(e.message, "Interrupted.");
        assert_eq!(e.atomic, Some(true));
        assert!(srv.docs("loja", "c").is_empty());
        assert_eq!(srv.ops().last().unwrap(), "abort");
    }

    /// The cancel request never answers: the rollback does not wait for it past the grace.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_cancel_without_an_answer_does_not_hold_the_rollback() {
        for (code, seconds) in [(ErrorCode::Timeout, 1), (ErrorCode::Interrupted, 30)] {
            let host = format!("fake://run-cancel-stuck-{seconds}");
            let srv = register_fake_docs(
                FakeDocs::new(&host)
                    .replica_set()
                    .hold_write("loja", "held", 1)
                    .kill_ops_after("never"),
            );
            let interrupt = async {
                if code == ErrorCode::Timeout {
                    never().await;
                }
                once(&srv, "insertOne loja.held").await;
            };
            let script = "db.c.insertOne({_id: 1}); db.held.insertOne({})";
            let run = mongo_write_until(&host, script, None, seconds, interrupt);
            let e = tokio::time::timeout(STOP_GRACE * 3, run)
                .await
                .expect("the cancel is bounded")
                .unwrap_err();
            assert_eq!((e.code, e.atomic), (code, Some(true)));
            assert!(srv.docs("loja", "c").is_empty());
            assert_eq!(srv.ops().last().unwrap(), "abort");
        }
    }

    /// The statement holds what the cancel request needs (a pool of one connection), so both
    /// go on together.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_cancel_waits_with_the_statement_not_for_it() {
        let host = "fake://run-cancel-pool";
        let srv = register_fake_docs(
            FakeDocs::new(host)
                .replica_set()
                .collection("loja", "big", vec![doc! {"_id": 1}])
                .hold_reads()
                .kill_ops_after("close loja.big"),
        );
        let stopped = std::cell::Cell::new(Instant::now());
        let interrupt = async {
            once(&srv, "find loja.big").await;
            stopped.set(Instant::now());
        };
        let script = "db.c.insertOne({_id: 1})\ndb.big.find()";
        let run = mongo_write_until(host, script, None, 30, interrupt);
        let e = tokio::time::timeout(STOP_GRACE * 3, run)
            .await
            .expect("the statement goes on")
            .unwrap_err();
        assert_eq!((e.code, e.atomic), (ErrorCode::Interrupted, Some(true)));
        let took = stopped.get().elapsed();
        assert!(took < STOP_GRACE / 2, "{took:?}");
        assert_eq!(srv.killed().len(), 1);
        assert_eq!(srv.ops().last().unwrap(), "abort");
    }

    /// Rows nobody takes any more do not keep a stopped statement, and its transaction, there.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_statement_stopped_while_it_sends_ends_at_once() {
        let host = "fake://run-stop-sending";
        let big = (0..5000).map(|i| doc! {"_id": i}).collect();
        let srv = register_fake_docs(
            FakeDocs::new(host)
                .replica_set()
                .collection("loja", "big", big),
        );
        let stopped = std::cell::Cell::new(Instant::now());
        // Looked at before each message is taken: by the second look the channel is full.
        let interrupt = std::future::poll_fn(|_| {
            if srv.batches("loja.big") < 5 {
                return std::task::Poll::Pending;
            }
            stopped.set(Instant::now());
            std::task::Poll::Ready(())
        });
        let script = "db.c.insertOne({_id: 1})\ndb.big.find()";
        let e = mongo_write_until(host, script, None, 30, interrupt)
            .await
            .unwrap_err();
        assert_eq!((e.code, e.atomic), (ErrorCode::Interrupted, Some(true)));
        let took = stopped.get().elapsed();
        assert!(took < STOP_GRACE / 2, "{took:?}");
        assert_eq!(srv.ops().last().unwrap(), "abort");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_nothing_runs_without_knowing_whether_there_are_transactions() {
        let host = "fake://run-hello-fails";
        let why = server_error("no hello");
        let srv = register_fake_docs(FakeDocs::new(host).replica_set().fail_tx_support(why));
        let e = mongo_write(host, "print('a')\ndb.c.insertOne({})")
            .await
            .unwrap_err();
        assert_eq!((e.code, e.atomic), (ErrorCode::Database, None));
        assert_eq!(e.message, "no hello");
        assert!(e.log.is_empty(), "{:?}", e.log);
        assert!(srv.ops().is_empty(), "{:?}", srv.ops());
        // The deadline and Ctrl+C hold there too.
        for (code, seconds) in [(ErrorCode::Timeout, 1), (ErrorCode::Interrupted, 30)] {
            let host = format!("fake://run-hello-held-{seconds}");
            let srv = register_fake_docs(FakeDocs::new(&host).replica_set().hold_tx_support());
            let interrupt = async {
                if code == ErrorCode::Timeout {
                    never().await;
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            };
            let run = mongo_write_until(&host, "db.c.insertOne({})", None, seconds, interrupt);
            let e = tokio::time::timeout(Duration::from_secs(10), run)
                .await
                .expect("the deadline holds")
                .unwrap_err();
            assert_eq!((e.code, e.atomic), (code, None));
            assert!(srv.ops().is_empty(), "{:?}", srv.ops());
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_rollback_without_an_answer_is_given_up() {
        let host = "fake://run-abort-held";
        let srv = register_fake_docs(FakeDocs::new(host).replica_set().hold_abort());
        let started = Instant::now();
        let run = mongo_write(host, "db.c.insertOne({_id: 1})\nnope()");
        let e = tokio::time::timeout(STOP_GRACE * 3, run)
            .await
            .expect("the rollback is bounded")
            .unwrap_err();
        let took = started.elapsed();
        assert!(took >= STOP_GRACE && took < STOP_GRACE * 2, "{took:?}");
        assert_eq!((e.code, e.atomic), (ErrorCode::Database, Some(true)));
        assert!(e.message.contains("nope"), "{e:?}");
        assert!(srv.docs("loja", "c").is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_commit_failures_are_errors() {
        // A refusal: nothing stayed.
        let host = "fake://run-commit-refused";
        let why = server_error("WriteConflict");
        let srv = register_fake_docs(FakeDocs::new(host).replica_set().fail_commit(1, why));
        let e = mongo_write(host, "print('a'); db.c.insertOne({_id: 1})")
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Database);
        assert_eq!(
            e.message,
            trf(Msg::MongoTxUndone, &[("error", &"WriteConflict")])
        );
        assert_eq!(e.atomic, Some(true));
        assert_eq!(e.log.len(), 2, "{:?}", e.log);
        assert!(srv.docs("loja", "c").is_empty());
        // No definite answer: nobody knows, and what is left of it is closed.
        let host = "fake://run-commit-lost";
        let srv = register_fake_docs(FakeDocs::new(host).replica_set().lose_commit(1));
        let e = mongo_write(host, "db.c.insertOne({_id: 1})")
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Database);
        assert_eq!(e.message, tr(Msg::MongoCommitUnknown));
        assert_eq!(e.atomic, None);
        assert_eq!(srv.ops().last().unwrap(), "abort");
        // A refused commit after one that worked.
        let host = "fake://run-commit-refused-second";
        let why = server_error("WriteConflict");
        let srv = register_fake_docs(FakeDocs::new(host).replica_set().fail_commit(2, why));
        let e = mongo_write(
            host,
            "db.c.insertOne({_id: 1}); db.x.drop(); db.c.insertOne({_id: 2})",
        )
        .await
        .unwrap_err();
        assert_eq!(e.atomic, Some(false));
        let kept = trf(Msg::MongoWritesKept, &[("n", &2)]);
        assert_eq!(e.log.last(), Some(&kept), "the first insert and the drop");
        assert_eq!(srv.docs("loja", "c"), [doc! {"_id": 1}]);
    }

    /// The deadline or Ctrl+C in the middle of a commit, the script's own or the one a
    /// `drop` makes.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_held_commit_is_unknown() {
        for (i, script) in [
            "db.c.insertOne({_id: 1})",
            "db.c.insertOne({_id: 1})\ndb.x.drop()",
        ]
        .iter()
        .enumerate()
        {
            for (code, seconds) in [(ErrorCode::Timeout, 2), (ErrorCode::Interrupted, 30)] {
                let host = format!("fake://run-commit-held-{i}-{seconds}");
                let srv = register_fake_docs(FakeDocs::new(&host).replica_set().hold_commit(1));
                let interrupt = async {
                    if code == ErrorCode::Timeout {
                        never().await;
                    }
                    once(&srv, "commit").await;
                };
                let e = mongo_write_until(&host, script, None, seconds, interrupt)
                    .await
                    .unwrap_err();
                assert_eq!(e.code, code, "{script}: {e:?}");
                assert!(
                    e.message.ends_with(tr(Msg::MongoCommitUnknown)),
                    "{script}: {e:?}"
                );
                assert_eq!(e.atomic, None, "{script}");
                assert_eq!(srv.ops().last().unwrap(), "abort", "{script}");
            }
        }
    }

    /// Nothing was written: the commit that got no answer is nobody's worry.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_held_commit_of_a_reading_script_was_not_applied() {
        let host = "fake://run-commit-held-reads";
        let srv = register_fake_docs(FakeDocs::new(host).replica_set().hold_commit(1));
        let e = mongo_write_until(host, "db.c.findOne()", None, 30, once(&srv, "commit"))
            .await
            .unwrap_err();
        assert_eq!(e.message, "Interrupted.");
        assert_eq!(e.atomic, None);
        assert_eq!(srv.ops().last().unwrap(), "abort");
    }

    /// An unknown commit is said, once, whatever the script does with its error.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_an_unknown_commit_is_always_said() {
        for (i, script) in [
            "db.c.insertOne({}); db.x.drop()",
            "db.c.insertOne({}); try { db.x.drop() } catch (e) {}",
            "db.c.insertOne({}); try { db.x.drop() } catch (e) {}; nope()",
        ]
        .iter()
        .enumerate()
        {
            let host = format!("fake://run-commit-unknown-{i}");
            register_fake_docs(FakeDocs::new(&host).replica_set().lose_commit(1));
            let e = mongo_write(&host, script).await.unwrap_err();
            let said = e.message.matches(tr(Msg::MongoCommitUnknown)).count();
            assert_eq!(said, 1, "{script}: {e:?}");
            assert_eq!(e.atomic, None, "{script}");
        }
    }

    /// The kind of what the script sent goes with its error, for the history.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_an_error_has_the_kind_of_what_was_sent() {
        let host = "fake://run-error-kind";
        register_fake_docs(FakeDocs::new(host).replica_set());
        for (script, kind) in [
            ("db.c.insertOne({}); nope()", Some(StatementKind::Insert)),
            (
                "db.c.deleteOne({}); db.c.drop(); nope()",
                Some(StatementKind::Ddl),
            ),
            // Nothing was sent.
            ("db.c.find(); nope()", None),
            ("db.adminCommand({shutdown: 1})", None),
        ] {
            let e = mongo_write(host, script).await.unwrap_err();
            assert_eq!(e.kind, kind, "{script}: {e:?}");
        }
    }

    /// Only a count stands between the two ends of the line: a script that prints both
    /// around anything else printed a line of its own.
    #[test]
    fn a_kept_line_holds_only_a_count() {
        for l in [Locale::En, Locale::PtBr] {
            with_locale(l, || {
                for msg in [Msg::MongoWritesKept, Msg::MongoWritesKeptInFlight] {
                    let (before, after) = tr(msg).split_once("{n}").unwrap();
                    for n in ["0", "1", "12345"] {
                        let line = trf(msg, &[("n", &n)]);
                        assert!(is_kept_line(&line), "{line}");
                    }
                    for middle in ["", "x", "1 and 2", &"long ".repeat(10_000)] {
                        let line = format!("{before}{middle}{after}");
                        assert!(!is_kept_line(&line), "{msg:?} {l:?} {}", middle.len());
                    }
                }
            });
        }
    }

    #[test]
    fn atomic_follows_the_counts() {
        let counts = |started, outside, kept, commit_unknown| WriteCounts {
            started,
            outside,
            kept,
            commit_unknown,
            ..WriteCounts::default()
        };
        for (counts, succeeded, failed) in [
            (counts(0, 0, 0, false), None, None),
            (counts(2, 0, 2, false), Some(true), Some(false)),
            (counts(2, 0, 0, false), Some(true), Some(true)),
            (counts(2, 1, 2, false), Some(false), Some(false)),
            // Sent outside, and nobody knows what it changed.
            (counts(1, 1, 0, false), Some(false), Some(false)),
            (counts(2, 1, 1, true), None, None),
        ] {
            assert_eq!(atomic(&counts, true), succeeded, "{counts:?}");
            assert_eq!(atomic(&counts, false), failed, "{counts:?}");
        }
    }

    /// Past the row limit the session stops reading by itself: a cancel would end the
    /// transaction, or leave a standalone script half done.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_truncated_result_still_commits() {
        let big: Vec<Document> = (0..5000).map(|i| doc! {"_id": i}).collect();
        for replica in [true, false] {
            for (i, script) in [
                "db.c.insertOne({_id: 1})\ndb.big.find()",
                "db.c.insertOne({_id: 1}); db.big.find()",
                "(db.c.insertOne({_id: 1}), db.big.find())",
            ]
            .iter()
            .enumerate()
            {
                let host = format!("fake://run-truncated-{replica}-{i}");
                let mut docs = FakeDocs::new(&host).collection("loja", "big", big.clone());
                if replica {
                    docs = docs.replica_set();
                }
                let srv = register_fake_docs(docs);
                let o = mongo_write_until(&host, script, Some(1), 30, never())
                    .await
                    .unwrap();
                assert!(o.truncated, "{host}");
                assert_eq!(o.rows, [vec![Value::Int(0)]], "{host}");
                assert_eq!(o.atomic, Some(replica), "{host}");
                assert_eq!(o.summary.rows_affected, Some(1), "{host}");
                assert_eq!(srv.docs("loja", "c"), [doc! {"_id": 1}], "{host}");
                assert!(srv.killed().is_empty(), "{host}: {:?}", srv.killed());
                // And it does stop: reading it all is 50 batches.
                assert!(srv.batches("loja.big") < 20, "{}", srv.batches("loja.big"));
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_standalone_timeout_counts_what_stayed() {
        for (i, script, msg) in [
            (
                0,
                "db.c.insertOne({_id: 1})\ndb.c.insertOne({_id: 2}); while (true) {}",
                Msg::MongoCancelledAfterWrites,
            ),
            // The statement that was running wrote nothing, and the log is full.
            (
                1,
                "db.c.insertMany([{_id: 1}]); db.c.insertOne({_id: 2})\n\
                 print('x'.repeat(2000000)); while (true) {}",
                Msg::MongoCancelledAfterWrites,
            ),
            (
                2,
                "db.c.insertOne({_id: 1})\n\
                 { db.c.insertOne({_id: 2}); db.held.insertOne({}) }",
                Msg::MongoCancelledInFlight,
            ),
        ] {
            let host = format!("fake://run-alone-timeout-{i}");
            let srv = register_fake_docs(FakeDocs::new(&host).hold_write("loja", "held", 1));
            let e = mongo_write_until(&host, script, None, 2, never())
                .await
                .unwrap_err();
            assert_eq!(e.code, ErrorCode::Timeout, "{script}");
            let stayed = trf(msg, &[("n", &2)]);
            assert_eq!(e.message, format!("Timed out. {stayed}"), "{script}");
            assert_eq!(e.atomic, Some(false), "{script}");
            assert_eq!(srv.docs("loja", "c").len(), 2, "{script}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_refusals_have_the_sql_codes() {
        let host = "fake://run-codes";
        let srv =
            register_fake_docs(FakeDocs::new(host).collection("loja", "c", vec![doc! {"_id": 1}]));
        let none = WriteFlags::default();
        let (insert, drop) = ("db.c.insertOne({})", "db.c.drop()");
        let admin = "db.runCommand({fakeAdmin: 1})";
        for (production, flags, script, code, hint) in [
            (false, none, insert, ErrorCode::ReadOnly, USE_WRITE),
            (true, none, insert, ErrorCode::ReadOnly, USE_WRITE),
            (false, none, admin, ErrorCode::ReadOnly, USE_WRITE),
            (
                true,
                FLAG,
                insert,
                ErrorCode::Production,
                USE_ALLOW_PRODUCTION,
            ),
            (
                true,
                FLAG,
                drop,
                ErrorCode::Production,
                USE_ALLOW_PRODUCTION,
            ),
            (true, BOTH, drop, ErrorCode::Destructive, MONGO_USE_THE_APP),
            (true, BOTH, admin, ErrorCode::Rejected, MONGO_USE_THE_APP),
            (false, FLAG, admin, ErrorCode::Rejected, MONGO_USE_THE_APP),
        ] {
            let at = format!("{script} production={production} {flags:?}");
            let e = mongo_with(host, production, flags, script)
                .await
                .unwrap_err();
            assert_eq!((e.code, e.hint.as_deref()), (code, Some(hint)), "{at}");
            assert_eq!(e.atomic, None, "{at}");
        }
        assert!(USE_WRITE.contains("--write"));
        assert!(srv.ops().is_empty(), "{:?}", srv.ops());
        for production in [false, true] {
            for flags in [none, FLAG, BOTH] {
                let o = mongo_with(host, production, flags, "db.c.find()")
                    .await
                    .unwrap();
                assert_eq!(o.rows, [vec![Value::Int(1)]]);
            }
        }
        // What the flags allow runs.
        for (production, flags, script) in [
            (false, FLAG, insert),
            (true, BOTH, insert),
            (false, FLAG, drop),
        ] {
            mongo_with(host, production, flags, script).await.unwrap();
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_script_errors_say_line_and_column_and_keep_the_log() {
        register_fake_docs(FakeDocs::new("fake://run-error"));
        let e = mongo_run("fake://run-error", "print('ok')\n  nope()", None)
            .await
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::Database);
        assert!(e.message.ends_with("(line 2, column 3)"), "{}", e.message);
        assert_eq!(e.log, ["ok"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_script_log_is_capped() {
        register_fake_docs(FakeDocs::new("fake://run-log"));
        // Each statement stays under the engine's own cap; together they do not.
        let script = "print('x'.repeat(600000))\nprint('y'.repeat(600000))\nprint('z')\n1";
        let o = mongo_run("fake://run-log", script, None).await.unwrap();
        let bytes: usize = o.log.iter().map(String::len).sum();
        assert!(bytes <= LOG_LIMIT + 64, "{bytes}");
        // Translated text: the locale is process-wide in lib tests and may turn pt-BR
        // midway (another test sets it).
        let cut = [Locale::En, Locale::PtBr].map(|l| with_locale(l, || tr(Msg::MongoOutputCut)));
        assert!(
            cut.contains(&o.log.last().unwrap().as_str()),
            "{:?}",
            o.log.last()
        );
        assert_eq!(
            o.log.iter().filter(|l| cut.contains(&l.as_str())).count(),
            1
        );
        assert!(!o.log.iter().any(|l| l == "z"), "nothing after the cut");
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_a_statement_cut_by_the_engine_cuts_the_script_once() {
        register_fake_docs(FakeDocs::new("fake://run-log-one"));
        // The first statement alone goes past the engine's cap, which keeps 1 + 4 × 262143
        // bytes (the next emoji would split): the engine's cut line, three bytes from the
        // limit, must not leave its `…` in the script's log before a second cut line.
        let script = "print('a' + '😀'.repeat(300000))\nprint('z')\n1";
        let o = mongo_run("fake://run-log-one", script, None).await.unwrap();
        let cut = [Locale::En, Locale::PtBr].map(|l| with_locale(l, || tr(Msg::MongoOutputCut)));
        assert_eq!(
            o.log.len(),
            2,
            "the kept part and one cut line: {:?}",
            &o.log[1..]
        );
        assert_eq!(o.log[0].len(), LOG_LIMIT - 3);
        assert!(cut.contains(&o.log[1].as_str()), "{:?}", o.log[1]);
    }

    fn names(o: &QueryOutcome) -> Vec<&str> {
        o.columns.iter().map(|c| c.name.as_str()).collect()
    }

    /// SQL and JavaScript in one script: each one in its place.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_script_with_selects() {
        let host = "fake://run-select";
        let found = doc! {"b": 2};
        let docs = FakeDocs::new(host).answer_aggregate("loja", "c", vec![found.clone(), found]);
        register_fake_docs(docs);
        let script = "const x = 1; SELECT a, b FROM c\n\nprint('é', x)\nSELECT b, a FROM c;";
        let o = mongo_run(host, script, None).await.unwrap();
        assert_eq!(o.log, ["é 1"]);
        assert_eq!(names(&o), ["b", "a"]);
        assert_eq!(o.rows, vec![vec![Value::Int(2), Value::Null]; 2]);
        // The limit is the one of any result.
        let o = mongo_run(host, script, Some(1)).await.unwrap();
        assert_eq!((o.rows.len(), o.truncated), (1, true));
        // A result that is not the last one is dropped.
        let o = mongo_run(host, "SELECT a FROM c;\n5", None).await.unwrap();
        assert_eq!(names(&o), ["result"]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_script_says_why_a_select_found_nothing() {
        let host = "fake://run-select-notes";
        let docs = FakeDocs::new(host).answer_aggregate("loja", "c", vec![]);
        register_fake_docs(docs);
        let sql = "SELECT a FROM c WHERE a = '2026-01-01'";
        let note = |l| {
            let note = crate::mongo::sql::translate(sql).unwrap().notes.remove(0);
            with_locale(l, || note.message())
        };
        let o = mongo_run(host, &format!("print('x')\n{sql}"), None).await;
        let o = o.unwrap();
        assert_eq!((names(&o), o.rows.len()), (vec!["a"], 0));
        assert_eq!(o.log.len(), 2, "{:?}", o.log);
        assert!([Locale::En, Locale::PtBr].map(note).contains(&o.log[1]));
    }

    /// Lines and columns count the whole file: its accents, its `\r\n` and the JavaScript
    /// before the statement.
    #[tokio::test(flavor = "multi_thread")]
    async fn mongo_script_error_in_a_select_says_where() {
        let host = "fake://run-select-where";
        let srv = register_fake_docs(FakeDocs::new(host));
        for (sql, column) in [
            ("SELECT 'é', a FROM c WHERE COUNT(*) > 1", 28),
            ("DELETE FROM c", 1),
        ] {
            for end in ["\n", "\r\n"] {
                let script = format!("const ação = 'é';{end}{end}/* é */ print(ação){end}{sql}");
                let e = mongo_run(host, &script, None).await.unwrap_err();
                assert!(
                    e.message.ends_with(&format!(" (line 4, column {column})")),
                    "{script:?}: {}",
                    e.message
                );
                assert_eq!(e.log, ["é"]);
            }
        }
        // On a line of its own, and after code on the same one.
        let script = "print('é');\r\nvar b = 'é'; SELECT 'ç',\r\n  a.b.c + FROM c";
        let e = mongo_run(host, script, None).await.unwrap_err();
        assert!(e.message.ends_with(" (line 3, column 11)"), "{}", e.message);
        assert!(srv.ops().is_empty(), "{:?}", srv.ops());
    }
}
