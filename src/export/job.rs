//! Background export of a result to a file.
//!
//! Two kinds of job, both writing off the UI thread and reporting through
//! [`AppEvent::Export`]:
//!
//! - [`spawn_file_export`] writes rows the app already holds, in a
//!   `spawn_blocking` task;
//! - [`spawn_query_export`] runs the statement again on a new connection and
//!   streams every row to the file: the session sends batches through a
//!   small [`RowSink`](crate::db::types::RowSink) and a blocking task writes
//!   them as they arrive.
//!
//! Both write to `.{name}.part` in the destination folder and rename it over
//! the destination once everything is written; an error or a cancellation
//! removes the temporary file, so no partial export is ever left behind.
//! Every job ends with exactly one `Done`, `Failed` or `Cancelled` event.

use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{mpsc as tmpsc, oneshot};

use crate::app::event::AppEvent;
use crate::config::connections::ConnectionConfig;
use crate::db::open_session;
use crate::db::types::{Column, SinkMsg, StatementKind, Value};
use crate::i18n::{tr, trf, Msg};
use crate::secrets::Secrets;
use crate::sql::{classify, tokenize, Dialect, TokenKind};

use super::{ExportOptions, Exporter, Format};

/// A `Progress` event is sent every this many rows.
const PROGRESS_EVERY: u64 = 5_000;

/// Capacity of the row channel between the session and the writer.
const SINK_CAPACITY: usize = 4;

/// Rows written between two cancellation checks of a file export.
const CHUNK_ROWS: usize = 1_000;

/// How often a running query export checks for a cancellation (and, for
/// engines that need it, re-sends the interrupt until the statement
/// returns).
const CANCEL_POLL: Duration = Duration::from_millis(50);

/// Words that make a `WITH` statement write (a data-modifying CTE).
const WRITE_WORDS: [&str; 5] = ["INSERT", "UPDATE", "DELETE", "REPLACE", "MERGE"];

/// Whether `sql` can safely run again for an "export all": a query
/// (`SELECT`, `VALUES`, ...) that writes nothing. A `WITH` statement
/// qualifies only when none of its keyword or bare-word tokens is
/// `INSERT`, `UPDATE`, `DELETE`, `REPLACE` or `MERGE` (strings, comments and
/// quoted identifiers do not count). Conservative: a CTE calling the
/// `replace()` function is refused too.
pub fn is_rerunnable(sql: &str, dialect: Dialect) -> bool {
    if classify(sql, dialect) != StatementKind::Select {
        return false;
    }
    let mut toks = tokenize(sql, dialect)
        .into_iter()
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment));
    let starts_with_with = toks
        .next()
        .is_some_and(|t| sql[t.start..t.end].eq_ignore_ascii_case("WITH"));
    !starts_with_with
        || !toks.any(|t| {
            matches!(t.kind, TokenKind::Keyword | TokenKind::Identifier)
                && WRITE_WORDS
                    .iter()
                    .any(|w| sql[t.start..t.end].eq_ignore_ascii_case(w))
        })
}

/// Which rows an export writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportScope {
    /// The rows already loaded in the grid.
    Loaded,
    /// Every row: the statement runs again on a new connection.
    All,
}

/// Everything an export needs besides the data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportRequest {
    /// Output format.
    pub format: Format,
    /// Which rows to write.
    pub scope: ExportScope,
    /// Destination file (already resolved: absolute, `~` expanded).
    pub path: PathBuf,
    /// Format options.
    pub options: ExportOptions,
}

/// Progress and outcome of an export job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportEvent {
    /// Rows written so far.
    Progress {
        /// Job id.
        id: u64,
        /// Rows written.
        rows: u64,
    },
    /// The file is complete.
    Done {
        /// Job id.
        id: u64,
        /// Rows written.
        rows: u64,
        /// Destination file.
        path: PathBuf,
    },
    /// The export failed; nothing was left at the destination.
    Failed {
        /// Job id.
        id: u64,
        /// What went wrong.
        message: String,
    },
    /// The export was cancelled; nothing was left at the destination.
    Cancelled {
        /// Job id.
        id: u64,
    },
}

/// State shared by a job and its handle.
#[derive(Debug, Default)]
struct Shared {
    cancelled: AtomicBool,
}

impl Shared {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

/// Controls a running export job.
#[derive(Debug)]
pub struct ExportHandle {
    /// Job id, echoed in its events.
    pub id: u64,
    shared: Arc<Shared>,
}

impl ExportHandle {
    /// Asks the job to stop; it then reports [`ExportEvent::Cancelled`]
    /// (unless it already finished). Safe to call more than once.
    pub fn cancel(&self) {
        // A running query notices within `CANCEL_POLL` and interrupts the
        // statement from its own task.
        self.shared.cancelled.store(true, Ordering::SeqCst);
    }
}

/// Why a job stopped before completing.
enum Stop {
    Cancelled,
    Failed(String),
}

/// Sends a job's events; a vanished receiver (UI gone) is ignored.
struct Reporter {
    id: u64,
    events: Sender<AppEvent>,
    /// Rows at which the next `Progress` is due.
    next_progress: u64,
}

impl Reporter {
    fn new(id: u64, events: Sender<AppEvent>) -> Self {
        Reporter {
            id,
            events,
            next_progress: PROGRESS_EVERY,
        }
    }

    fn send(&self, ev: ExportEvent) {
        let _ = self.events.send(AppEvent::Export(ev));
    }

    /// Reports progress each time `rows` crosses a multiple of
    /// [`PROGRESS_EVERY`].
    fn progress(&mut self, rows: u64) {
        if rows >= self.next_progress {
            self.send(ExportEvent::Progress {
                id: self.id,
                rows: rows / PROGRESS_EVERY * PROGRESS_EVERY,
            });
            self.next_progress = (rows / PROGRESS_EVERY + 1) * PROGRESS_EVERY;
        }
    }

    /// Sends the job's single final event.
    fn finish(self, res: Result<(u64, PathBuf), Stop>) {
        let id = self.id;
        self.send(match res {
            Ok((rows, path)) => ExportEvent::Done { id, rows, path },
            Err(Stop::Cancelled) => ExportEvent::Cancelled { id },
            Err(Stop::Failed(message)) => ExportEvent::Failed { id, message },
        });
    }
}

/// `path: error`, for I/O failures.
fn io_message(path: &Path, e: &io::Error) -> String {
    format!("{}: {e}", path.display())
}

/// The temporary `.{name}.part` file an export writes before renaming it
/// over the destination. Dropping it without [`PartFile::commit`] removes
/// the temporary file, so errors, cancellations and panics leave nothing.
/// It only exists for a file this job created: a `.part` already there
/// (another export to the same destination) fails the job and is left alone.
struct PartFile {
    part: PathBuf,
    dest: PathBuf,
    committed: bool,
}

impl PartFile {
    /// Creates the temporary file next to `dest`. The folder must exist.
    fn create(dest: &Path) -> Result<(PartFile, File), Stop> {
        let name = dest
            .file_name()
            .ok_or_else(|| Stop::Failed(tr(Msg::WsInvalidName).to_string()))?;
        let dir = dest.parent().unwrap_or_else(|| Path::new("."));
        if !dir.is_dir() {
            return Err(Stop::Failed(trf(
                Msg::ExportDirMissing,
                &[("dir", &dir.display())],
            )));
        }
        let mut part_name = std::ffi::OsString::from(".");
        part_name.push(name);
        part_name.push(".part");
        let part = dir.join(part_name);
        // `create_new`: never truncate the file of another export still
        // writing to the same destination (and never remove it: the guard
        // below only exists once this job created its own file).
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)
            .map_err(|e| {
                if e.kind() == io::ErrorKind::AlreadyExists {
                    Stop::Failed(trf(Msg::ExportInProgress, &[("path", &part.display())]))
                } else {
                    Stop::Failed(io_message(&part, &e))
                }
            })?;
        Ok((
            PartFile {
                part,
                dest: dest.to_path_buf(),
                committed: false,
            },
            file,
        ))
    }

    /// Flushes `w` to disk and renames the temporary file over the
    /// destination.
    fn commit(mut self, w: BufWriter<File>) -> Result<PathBuf, Stop> {
        let fail = |e: io::Error| Stop::Failed(io_message(&self.part, &e));
        let file = w.into_inner().map_err(|e| fail(e.into_error()))?;
        file.sync_all().map_err(fail)?;
        drop(file);
        std::fs::rename(&self.part, &self.dest)
            .map_err(|e| Stop::Failed(io_message(&self.dest, &e)))?;
        self.committed = true;
        Ok(self.dest.clone())
    }
}

impl Drop for PartFile {
    fn drop(&mut self) {
        if !self.committed {
            let _ = std::fs::remove_file(&self.part);
        }
    }
}

/// Turns a write error into a failure message.
fn write_failed(part: &PartFile) -> impl Fn(io::Error) -> Stop {
    let path = part.part.clone();
    move |e| Stop::Failed(io_message(&path, &e))
}

/// Writes rows the app already holds, checking for cancellation between
/// chunks.
fn write_loaded(
    req: &ExportRequest,
    columns: &[Column],
    rows: &[Vec<Value>],
    shared: &Shared,
    report: &mut Reporter,
) -> Result<(u64, PathBuf), Stop> {
    let (part, file) = PartFile::create(&req.path)?;
    let fail = write_failed(&part);
    let mut ex = Exporter::new(
        BufWriter::new(file),
        req.format,
        req.options.clone(),
        columns,
    )
    .map_err(&fail)?;
    for chunk in rows.chunks(CHUNK_ROWS) {
        if shared.is_cancelled() {
            return Err(Stop::Cancelled);
        }
        ex.write_rows(chunk).map_err(&fail)?;
        report.progress(ex.rows_written());
    }
    if shared.is_cancelled() {
        return Err(Stop::Cancelled);
    }
    let n = ex.rows_written();
    let w = ex.finish().map_err(&fail)?;
    Ok((n, part.commit(w)?))
}

/// Writes `rows` to `req.path` in a blocking task.
pub fn spawn_file_export(
    rt: &tokio::runtime::Handle,
    id: u64,
    req: ExportRequest,
    columns: Vec<Column>,
    rows: Vec<Vec<Value>>,
    events: Sender<AppEvent>,
) -> ExportHandle {
    let shared = Arc::new(Shared::default());
    let job = Arc::clone(&shared);
    rt.spawn_blocking(move || {
        let mut report = Reporter::new(id, events);
        let res = write_loaded(&req, &columns, &rows, &job, &mut report);
        report.finish(res);
    });
    ExportHandle { id, shared }
}

/// Writes what the session streams through `rx`, then waits for the
/// statement's `outcome` before committing the file. Runs on a blocking
/// thread. Dropping `rx` early (cancel, write error) makes the session's
/// `sink.send` fail, which stops the statement.
fn write_stream(
    req: &ExportRequest,
    mut rx: tmpsc::Receiver<SinkMsg>,
    outcome: oneshot::Receiver<Result<(), String>>,
    shared: &Shared,
    report: &mut Reporter,
) -> Result<(u64, PathBuf), Stop> {
    let (part, file) = PartFile::create(&req.path)?;
    let fail = write_failed(&part);
    let mut file = Some(file);
    let mut ex: Option<Exporter<BufWriter<File>>> = None;
    while let Some(msg) = rx.blocking_recv() {
        if shared.is_cancelled() {
            return Err(Stop::Cancelled);
        }
        match msg {
            SinkMsg::Columns(columns) => {
                if let Some(f) = file.take() {
                    let w = BufWriter::new(f);
                    ex = Some(
                        Exporter::new(w, req.format, req.options.clone(), &columns)
                            .map_err(&fail)?,
                    );
                }
            }
            SinkMsg::Rows(rows) => {
                // Drivers send the columns first; rows without them are dropped.
                if let Some(ex) = ex.as_mut() {
                    ex.write_rows(&rows).map_err(&fail)?;
                    report.progress(ex.rows_written());
                }
            }
        }
    }
    drop(rx);
    // The sink is gone: the statement has ended (or its task was dropped).
    match outcome.blocking_recv() {
        _ if shared.is_cancelled() => return Err(Stop::Cancelled),
        Ok(Ok(())) => {}
        Ok(Err(message)) => return Err(Stop::Failed(message)),
        // The runtime is shutting down.
        Err(_) => return Err(Stop::Cancelled),
    }
    let ex = match (ex, file) {
        (Some(ex), _) => ex,
        // A statement without a result set: an empty export.
        (None, Some(f)) => {
            Exporter::new(BufWriter::new(f), req.format, req.options.clone(), &[]).map_err(&fail)?
        }
        (None, None) => return Err(Stop::Failed(tr(Msg::NothingToExport).to_string())),
    };
    let n = ex.rows_written();
    let w = ex.finish().map_err(&fail)?;
    Ok((n, part.commit(w)?))
}

/// Connects, runs `sql` into `sink` and returns how the statement ended.
/// While it runs, a cancellation interrupts it (again every poll for
/// engines with [`Session::cancel_retry`](crate::db::Session::cancel_retry)).
async fn run_query(
    cfg: &ConnectionConfig,
    secrets: &Secrets,
    timeout: Duration,
    sql: &str,
    sink: tmpsc::Sender<SinkMsg>,
    shared: &Shared,
) -> Result<(), String> {
    let mut session = open_session(cfg, None, secrets, timeout)
        .await
        .map_err(|e| e.localized())?;
    let cancel = session.cancel_handle();
    let repeat = session.cancel_retry().is_some();
    // Cancelled while connecting, or the writer already gave up.
    if shared.is_cancelled() || sink.is_closed() {
        return Ok(());
    }
    let exec = session.execute(sql, sink);
    tokio::pin!(exec);
    let mut poll = tokio::time::interval(CANCEL_POLL);
    let mut sent = false;
    let res = loop {
        tokio::select! {
            res = &mut exec => break res,
            _ = poll.tick() => {
                if shared.is_cancelled() && (repeat || !sent) {
                    sent = true;
                    drop(tokio::spawn(cancel.start()));
                }
            }
        }
    };
    res.map(|_| ()).map_err(|e| e.localized())
}

/// Runs `sql` on a new connection made from `cfg` (through
/// [`open_session`], with passwords from `secrets` and the connect
/// `timeout`) and streams every row to `req.path`.
#[allow(clippy::too_many_arguments)]
pub fn spawn_query_export(
    rt: &tokio::runtime::Handle,
    id: u64,
    cfg: ConnectionConfig,
    secrets: Secrets,
    timeout: Duration,
    sql: String,
    req: ExportRequest,
    events: Sender<AppEvent>,
) -> ExportHandle {
    let shared = Arc::new(Shared::default());
    let (sink, rx) = tmpsc::channel(SINK_CAPACITY);
    let (outcome_tx, outcome_rx) = oneshot::channel();
    let writer = Arc::clone(&shared);
    rt.spawn_blocking(move || {
        let mut report = Reporter::new(id, events);
        let res = write_stream(&req, rx, outcome_rx, &writer, &mut report);
        report.finish(res);
    });
    let query = Arc::clone(&shared);
    rt.spawn(async move {
        let res = run_query(&cfg, &secrets, timeout, &sql, sink, &query).await;
        let _ = outcome_tx.send(res);
    });
    ExportHandle { id, shared }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::connections::{ConnectionParams, TxDefault};
    use crate::db::types::DriverKind;
    use crate::export::to_string;
    use sqlx::sqlite::SqliteConnectOptions;
    use sqlx::{ConnectOptions, Connection};
    use std::path::Path;
    use std::sync::mpsc::{self, Receiver};
    use std::time::{Duration, Instant};
    use tokio::runtime::Runtime;

    const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

    fn secrets() -> Secrets {
        Secrets::new(Arc::new(crate::secrets::MemorySecretStore::new()))
    }

    const TIMEOUT: Duration = Duration::from_secs(5);
    /// Runs for minutes unless interrupted.
    const LONG_QUERY: &str = "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c \
         WHERE x < 1000000000) SELECT count(*) FROM c";

    fn cols(names: &[&str]) -> Vec<Column> {
        names
            .iter()
            .map(|n| Column {
                name: (*n).into(),
                type_name: "TEXT".into(),
            })
            .collect()
    }

    /// The fixture `F` of the serializer tests.
    fn fixture() -> (Vec<Column>, Vec<Vec<Value>>) {
        (
            cols(&["id", "name", "note"]),
            vec![
                vec![
                    Value::Int(1),
                    Value::Text("Ana".into()),
                    Value::Text("a,b".into()),
                ],
                vec![Value::Int(2), Value::Text("Bia \"B\"".into()), Value::Null],
            ],
        )
    }

    fn opts() -> ExportOptions {
        ExportOptions {
            headers: true,
            table: "people".into(),
            dialect: Dialect::Sqlite,
        }
    }

    fn req(path: PathBuf, scope: ExportScope) -> ExportRequest {
        ExportRequest {
            format: Format::Csv,
            scope,
            path,
            options: opts(),
        }
    }

    /// Waits for the job's final event, skipping progress.
    fn final_event(rx: &Receiver<AppEvent>, timeout: Duration) -> ExportEvent {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok(AppEvent::Export(ExportEvent::Progress { .. })) => {}
                Ok(AppEvent::Export(ev)) => return ev,
                Ok(other) => panic!("unexpected event {other:?}"),
                Err(e) => panic!("{e:?} waiting for the export to end"),
            }
        }
    }

    fn entries(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    /// A database with `n(x)` = 1..=1200.
    fn make_db(rt: &Runtime, dir: &Path) -> ConnectionConfig {
        let path = dir.join("db.sqlite");
        rt.block_on(async {
            let mut c = SqliteConnectOptions::new()
                .filename(&path)
                .create_if_missing(true)
                .connect()
                .await
                .unwrap();
            for sql in [
                "CREATE TABLE n(x INTEGER)",
                "INSERT INTO n WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c WHERE x<1200) SELECT x FROM c",
            ] {
                sqlx::query(sql).execute(&mut c).await.unwrap();
            }
            c.close().await.unwrap();
        });
        ConnectionConfig {
            id: "t".into(),
            name: "t".into(),
            kind: DriverKind::Sqlite,
            production: false,
            transactions: TxDefault::Default,
            params: ConnectionParams::Sqlite { path },
        }
    }

    #[test]
    fn rerunnable_only_for_queries_that_write_nothing() {
        let d = Dialect::Sqlite;
        assert!(is_rerunnable("select x from n", d));
        assert!(is_rerunnable("select 'delete'", d));
        assert!(is_rerunnable("with x as (select 1) select * from x", d));
        assert!(is_rerunnable(
            "with x as (select 1 /* update */) select 'insert' from x",
            d
        ));
        assert!(!is_rerunnable("insert into t select 1 returning x", d));
        assert!(!is_rerunnable("update t set a = 1 returning a", d));
        assert!(!is_rerunnable(
            "with d as (delete from t returning *) select * from d",
            d
        ));
        assert!(!is_rerunnable(
            "with m as (merge into t using s on true) select 1",
            Dialect::Postgres
        ));
        assert!(!is_rerunnable("create table t(a)", d));
    }

    #[test]
    fn file_export_writes_atomically() {
        let rt = Runtime::new().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("out.csv");
        let (c, r) = fixture();
        let (tx, rx) = mpsc::channel();
        let h = spawn_file_export(
            rt.handle(),
            3,
            req(out.clone(), ExportScope::Loaded),
            c.clone(),
            r.clone(),
            tx,
        );
        assert_eq!(h.id, 3);
        assert_eq!(
            final_event(&rx, TIMEOUT),
            ExportEvent::Done {
                id: 3,
                rows: 2,
                path: out.clone()
            }
        );
        assert_eq!(
            std::fs::read_to_string(&out).unwrap(),
            to_string(Format::Csv, &opts(), &c, &r)
        );
        assert_eq!(entries(tmp.path()), vec!["out.csv".to_string()]);
        assert!(!tmp.path().join(".out.csv.part").exists());
    }

    #[test]
    fn file_export_replaces_an_existing_file() {
        let rt = Runtime::new().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("out.csv");
        std::fs::write(
            &out,
            "old contents that are longer than the export\n".repeat(9),
        )
        .unwrap();
        let (c, r) = fixture();
        let (tx, rx) = mpsc::channel();
        spawn_file_export(
            rt.handle(),
            1,
            req(out.clone(), ExportScope::Loaded),
            c.clone(),
            r.clone(),
            tx,
        );
        assert!(matches!(
            final_event(&rx, TIMEOUT),
            ExportEvent::Done { .. }
        ));
        assert_eq!(
            std::fs::read_to_string(&out).unwrap(),
            to_string(Format::Csv, &opts(), &c, &r)
        );
    }

    #[test]
    fn missing_directory_fails_cleanly() {
        let rt = Runtime::new().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("nao/existe/out.csv");
        let (c, r) = fixture();
        let (tx, rx) = mpsc::channel();
        spawn_file_export(
            rt.handle(),
            4,
            req(out.clone(), ExportScope::Loaded),
            c,
            r,
            tx,
        );
        match final_event(&rx, TIMEOUT) {
            ExportEvent::Failed { id: 4, message } => {
                assert!(message.contains("nao"), "{message}");
            }
            other => panic!("{other:?}"),
        }
        assert!(entries(tmp.path()).is_empty());

        // The query export checks the folder before connecting too.
        let cfg = make_db(&rt, tmp.path());
        let (tx, rx) = mpsc::channel();
        spawn_query_export(
            rt.handle(),
            5,
            cfg,
            secrets(),
            CONNECT_TIMEOUT,
            "select x from n".into(),
            req(out, ExportScope::All),
            tx,
        );
        assert!(matches!(
            final_event(&rx, TIMEOUT),
            ExportEvent::Failed { id: 5, .. }
        ));
        assert_eq!(entries(tmp.path()), vec!["db.sqlite".to_string()]);
    }

    #[cfg(unix)]
    #[test]
    fn read_only_directory_fails_without_leftovers() {
        use std::os::unix::fs::PermissionsExt;
        let rt = Runtime::new().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("ro");
        std::fs::create_dir(&dir).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        // Root ignores permissions: nothing to check then.
        if std::fs::write(dir.join("probe"), "").is_ok() {
            return;
        }
        let (c, r) = fixture();
        let (tx, rx) = mpsc::channel();
        spawn_file_export(
            rt.handle(),
            6,
            req(dir.join("out.csv"), ExportScope::Loaded),
            c,
            r,
            tx,
        );
        assert!(matches!(
            final_event(&rx, TIMEOUT),
            ExportEvent::Failed { id: 6, .. }
        ));
        assert!(entries(&dir).is_empty());
    }

    #[test]
    fn second_export_to_the_same_file_fails_and_spares_the_first() {
        let rt = Runtime::new().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let cfg = make_db(&rt, tmp.path());
        let out = tmp.path().join("same.csv");
        let part = tmp.path().join(".same.csv.part");
        let (tx1, rx1) = mpsc::channel();
        // Paused until cancelled: its `.part` stays in place meanwhile.
        let first = spawn_query_export(
            rt.handle(),
            20,
            cfg.clone(),
            secrets(),
            CONNECT_TIMEOUT,
            LONG_QUERY.into(),
            req(out.clone(), ExportScope::All),
            tx1,
        );
        let deadline = Instant::now() + TIMEOUT;
        while !part.exists() {
            assert!(Instant::now() < deadline, "first .part never appeared");
            std::thread::sleep(Duration::from_millis(5));
        }
        let (c, r) = fixture();
        let (tx2, rx2) = mpsc::channel();
        spawn_file_export(
            rt.handle(),
            21,
            req(out.clone(), ExportScope::Loaded),
            c,
            r,
            tx2,
        );
        match final_event(&rx2, TIMEOUT) {
            ExportEvent::Failed { id: 21, message } => {
                assert_eq!(
                    message,
                    trf(Msg::ExportInProgress, &[("path", &part.display())])
                );
            }
            other => panic!("{other:?}"),
        }
        // The first job's file is untouched and still there.
        assert!(part.exists());
        assert!(!out.exists());
        let (tx3, rx3) = mpsc::channel();
        spawn_query_export(
            rt.handle(),
            22,
            cfg,
            secrets(),
            CONNECT_TIMEOUT,
            "select x from n".into(),
            req(out.clone(), ExportScope::All),
            tx3,
        );
        assert!(matches!(
            final_event(&rx3, TIMEOUT),
            ExportEvent::Failed { id: 22, .. }
        ));
        assert!(part.exists());
        first.cancel();
        assert_eq!(
            final_event(&rx1, Duration::from_secs(2)),
            ExportEvent::Cancelled { id: 20 }
        );
        assert_eq!(entries(tmp.path()), vec!["db.sqlite".to_string()]);
    }

    #[test]
    fn concurrent_exports_to_the_same_file_never_corrupt_it() {
        let rt = Runtime::new().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let cfg = make_db(&rt, tmp.path());
        let out = tmp.path().join("race.csv");
        let (tx, rx) = mpsc::channel();
        for id in 0..2 {
            spawn_query_export(
                rt.handle(),
                id,
                cfg.clone(),
                secrets(),
                CONNECT_TIMEOUT,
                "select x from n".into(),
                req(out.clone(), ExportScope::All),
                tx.clone(),
            );
        }
        drop(tx);
        let ends = [final_event(&rx, TIMEOUT), final_event(&rx, TIMEOUT)];
        // Whatever the timing, every Done left a complete file.
        assert!(ends
            .iter()
            .any(|e| matches!(e, ExportEvent::Done { rows: 1200, .. })));
        let text = std::fs::read_to_string(&out).unwrap();
        assert_eq!(text.lines().count(), 1201);
        assert!(text.ends_with("\n1200\n"));
        assert!(!tmp.path().join(".race.csv.part").exists());
    }

    #[test]
    fn query_export_streams_all_rows() {
        let rt = Runtime::new().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let cfg = make_db(&rt, tmp.path());
        let out = tmp.path().join("n.csv");
        let (tx, rx) = mpsc::channel();
        spawn_query_export(
            rt.handle(),
            8,
            cfg,
            secrets(),
            CONNECT_TIMEOUT,
            "select x from n".into(),
            req(out.clone(), ExportScope::All),
            tx,
        );
        assert_eq!(
            final_event(&rx, TIMEOUT),
            ExportEvent::Done {
                id: 8,
                rows: 1200,
                path: out.clone()
            }
        );
        let text = std::fs::read_to_string(&out).unwrap();
        assert_eq!(text.lines().count(), 1201);
        assert!(text.starts_with("x\n1\n2\n"));
        assert!(text.ends_with("\n1200\n"));
        assert!(!tmp.path().join(".n.csv.part").exists());
    }

    #[test]
    fn query_export_reports_sql_errors() {
        let rt = Runtime::new().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let cfg = make_db(&rt, tmp.path());
        let out = tmp.path().join("bad.csv");
        let (tx, rx) = mpsc::channel();
        spawn_query_export(
            rt.handle(),
            9,
            cfg,
            secrets(),
            CONNECT_TIMEOUT,
            "select nope from n".into(),
            req(out.clone(), ExportScope::All),
            tx,
        );
        match final_event(&rx, TIMEOUT) {
            ExportEvent::Failed { id: 9, message } => {
                assert!(message.contains("nope"), "{message}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(entries(tmp.path()), vec!["db.sqlite".to_string()]);
    }

    #[test]
    fn query_export_cancel_removes_partial() {
        let rt = Runtime::new().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let cfg = make_db(&rt, tmp.path());
        let out = tmp.path().join("long.csv");
        let (tx, rx) = mpsc::channel();
        let h = spawn_query_export(
            rt.handle(),
            10,
            cfg,
            secrets(),
            CONNECT_TIMEOUT,
            LONG_QUERY.into(),
            req(out.clone(), ExportScope::All),
            tx,
        );
        std::thread::sleep(Duration::from_millis(200));
        let asked = Instant::now();
        h.cancel();
        assert_eq!(
            final_event(&rx, Duration::from_secs(2)),
            ExportEvent::Cancelled { id: 10 }
        );
        assert!(asked.elapsed() < Duration::from_secs(2));
        assert!(!out.exists());
        assert!(!tmp.path().join(".long.csv.part").exists());
        assert_eq!(entries(tmp.path()), vec!["db.sqlite".to_string()]);
    }

    #[test]
    fn cancel_while_streaming_rows_removes_partial() {
        let rt = Runtime::new().unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let cfg = make_db(&rt, tmp.path());
        let out = tmp.path().join("rows.csv");
        let (tx, rx) = mpsc::channel();
        // Endless rows: only the cancellation ends it.
        let h = spawn_query_export(
            rt.handle(),
            11,
            cfg,
            secrets(),
            CONNECT_TIMEOUT,
            "WITH RECURSIVE c(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM c \
             WHERE x < 1000000000) SELECT x FROM c"
                .into(),
            req(out.clone(), ExportScope::All),
            tx,
        );
        // Wait until rows are flowing (the first progress event).
        match rx.recv_timeout(TIMEOUT) {
            Ok(AppEvent::Export(ExportEvent::Progress { id: 11, rows })) => {
                assert_eq!(rows, 5_000);
            }
            other => panic!("{other:?}"),
        }
        h.cancel();
        h.cancel();
        assert_eq!(
            final_event(&rx, Duration::from_secs(2)),
            ExportEvent::Cancelled { id: 11 }
        );
        assert_eq!(entries(tmp.path()), vec!["db.sqlite".to_string()]);
    }
}
