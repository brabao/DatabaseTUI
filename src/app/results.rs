//! Result grid actions of the [`App`]: copying the selected cell or range,
//! exporting the result to a file, and the text view of a result.

use std::path::Path;

use super::connect::{needs_password, PendingConnect};
use super::keys::Action;
use super::layout::{BottomTab, Focus, PanelKey};
use super::App;
use crate::clipboard::CopyResult;
use crate::clipboard::OSC52_MAX;
use crate::db::types::{Column, Value};
use crate::db::worker::SessionCommand;
use crate::db::DbError;
use crate::export::job::{
    is_rerunnable, spawn_file_export, spawn_query_export, ConnectSpec, ExportEvent, ExportHandle,
    ExportRequest, ExportScope, QuerySource,
};
use crate::export::{guess_table, CappedWriter, ExportOptions, Exporter, Format};
use crate::fuzzy::fold;
use crate::i18n::{tr, trf, Msg};
use crate::lang::{language_for, Language};
use crate::result::{
    clamp_range, find_cell_within, pretty_value, FindOutcome, ResultTab, SearchResume,
};
use crate::result_text::{TextFlavor, TextView};
use crate::sql::Dialect;
use crate::ui::input_line::{InputOutcome, LineInput};
use crate::ui::modal::{CopyAsState, ExportFormState, Modal, ModalAction, TextViewState};
use crate::ui::statusbar::MessageLevel;
use crossterm::event::KeyEvent;

/// A running export job.
#[derive(Debug)]
pub(super) struct RunningExport {
    /// Id of the editor tab that started it (`F9` there cancels it).
    pub(super) tab: u64,
    /// Controls the job.
    pub(super) handle: ExportHandle,
    /// What it writes (with the result an "all rows" export runs again):
    /// the export started again after a password prompt.
    pub(super) request: ExportRequest,
    /// The connection an "all rows" export connects to.
    pub(super) conn: Option<String>,
    /// Columns the file left out ([`ExportEvent::ColumnsLeftOut`]), told
    /// with the job's outcome.
    pub(super) left_out: usize,
}

/// Table name used in `INSERT` statements when the SQL gives none.
const DEFAULT_TABLE: &str = "my_table";

/// Rows cloned at a time while formatting a range.
const CHUNK_ROWS: usize = 256;

/// Formats the `cols` slice of `rows` in `format`, a chunk of rows at a time
/// (never cloning the whole range). `None` when the output would exceed
/// `cap` bytes; the work stops as soon as that is known.
fn format_range(
    format: Format,
    opts: &ExportOptions,
    columns: &[Column],
    rows: &[Vec<Value>],
    cols: std::ops::Range<usize>,
    cap: usize,
) -> Option<String> {
    let mut exporter = Exporter::new(CappedWriter::new(cap), format, opts.clone(), columns).ok()?;
    // Aligned text only writes at the end: bound its buffered cells by the
    // size of their text instead.
    let mut buffered = 0usize;
    for chunk in rows.chunks(CHUNK_ROWS) {
        let batch: Vec<Vec<Value>> = chunk
            .iter()
            .map(|row| {
                cols.clone()
                    .map(|c| row.get(c).cloned().unwrap_or(Value::Null))
                    .collect()
            })
            .collect();
        if format == Format::Text {
            buffered += batch
                .iter()
                .flatten()
                .map(|v| v.full_text().len())
                .sum::<usize>();
            if buffered > cap {
                return None;
            }
        }
        exporter.write_rows(&batch).ok()?;
    }
    exporter.finish().ok().map(CappedWriter::into_string)
}

/// The dialect `SQL INSERT` is written in for a result in `lang`: that of
/// its SQL, or generic SQL for MongoDB's documents.
fn insert_dialect(lang: Language) -> Dialect {
    match lang {
        Language::Sql(d) => d,
        Language::MongoShell => Dialect::Generic,
    }
}

impl App {
    /// Result: copies the selected cell (its full value) or range (in the
    /// current copy format) of the result tab shown.
    pub(super) fn copy_selection(&mut self) {
        if self.shows_text() {
            return self.copy_result_text();
        }
        let lang = self.active_language();
        let dialect = insert_dialect(lang);
        let documents = lang == Language::MongoShell;
        let cap = self.copy_cap();
        let copied = {
            let Some(tab) = self.tabs.active().results.active() else {
                return self.nothing_to_copy();
            };
            if tab.rs.error.is_some() {
                return self.nothing_to_copy();
            }
            let Some((rows, cols)) = clamp_range(&tab.rs, &tab.grid.selection()) else {
                return self.nothing_to_copy();
            };
            if rows.len() == 1 && cols.len() == 1 {
                let text = tab.rs.rows()[rows.start][cols.start]
                    .full_text()
                    .into_owned();
                Some((text, tr(Msg::CopiedCell).to_string()))
            } else {
                let opts = ExportOptions {
                    headers: self.copy_headers,
                    table: guess_table(&tab.sql, dialect).unwrap_or_else(|| DEFAULT_TABLE.into()),
                    dialect,
                    documents,
                };
                let n = rows.len();
                format_range(
                    self.copy_format,
                    &opts,
                    &tab.rs.columns()[cols.clone()],
                    &tab.rs.rows()[rows],
                    cols,
                    cap,
                )
                .map(|text| {
                    let status = trf(
                        Msg::CopiedRows,
                        &[("n", &n), ("format", &self.copy_format.label())],
                    );
                    (text, status)
                })
            }
        };
        match copied {
            Some((text, status)) => self.copy_saying(text, status),
            None => self.set_status(tr(Msg::ClipboardTooLarge), MessageLevel::Warning),
        }
    }

    /// Copies `text`; `status` says what was copied unless it is too large for the
    /// terminal.
    fn copy_saying(&mut self, text: String, status: String) {
        if self.clipboard.copy(text) == CopyResult::TooLargeForTerminal {
            self.set_status(tr(Msg::ClipboardTooLarge), MessageLevel::Warning);
        } else {
            self.set_status(status, MessageLevel::Info);
        }
    }

    /// Bytes a copy may take before it is given up. Over the OSC 52 budget
    /// the copy cannot reach the terminal anyway: formatting stops as soon
    /// as it is exceeded. With the system clipboard in use there is no such
    /// limit and the whole text is built here, synchronously.
    fn copy_cap(&self) -> usize {
        if self.clipboard.uses_system() {
            usize::MAX
        } else {
            OSC52_MAX / 4 * 3
        }
    }

    /// Result: shows the whole value of the selected cell.
    pub(super) fn view_cell(&mut self) {
        let view = self.tabs.active().results.active().and_then(|tab| {
            if tab.rs.error.is_some() {
                return None;
            }
            let col = tab.rs.columns().get(tab.grid.col)?;
            let value = tab.rs.rows().get(tab.grid.row)?.get(tab.grid.col)?;
            let title = if col.type_name.is_empty() {
                col.name.clone()
            } else {
                format!("{} ({})", col.name, col.type_name)
            };
            Some(TextViewState::new(title, pretty_value(value)))
        });
        match view {
            Some(st) => self.modal = Some(Modal::TextView(st)),
            None => self.set_status(tr(Msg::NoCell), MessageLevel::Warning),
        }
    }

    /// Copies `text` and reports it as a copied value.
    pub(super) fn copy_text(&mut self, text: String) {
        self.copy_saying(text, tr(Msg::CopiedCell).to_string());
    }

    /// Result: opens the "Copy as…" dialog with the current copy settings
    /// (nothing to copy: only says so).
    pub(super) fn open_copy_as(&mut self) {
        let has_cells = self
            .tabs
            .active()
            .results
            .active()
            .is_some_and(|t| t.rs.error.is_none() && t.rs.row_count() > 0);
        if !has_cells {
            return self.nothing_to_copy();
        }
        self.modal = Some(Modal::CopyAs(CopyAsState {
            format: self.copy_format,
            headers: self.copy_headers,
        }));
    }

    /// Language of the connection that produced the result shown, or else
    /// of the active tab's connection.
    fn active_language(&self) -> Language {
        let tab = self.tabs.active();
        let cfg = tab
            .results
            .active()
            .and_then(|r| r.connection_id.as_deref())
            .or(tab.connection_id.as_deref())
            .and_then(|id| self.store.get(id));
        language_for(cfg)
    }

    /// The result tab shown, when it holds rows that can be exported.
    fn exportable(&self) -> Option<&ResultTab> {
        self.tabs
            .active()
            .results
            .active()
            .filter(|t| t.rs.error.is_none() && !t.rs.columns().is_empty())
    }

    /// Result: opens the export dialog for the result tab shown. "All rows"
    /// is offered when the result is not complete and its statement can run
    /// again without writing ([`is_rerunnable`]).
    pub(super) fn open_export(&mut self) {
        let lang = self.active_language();
        let dialect = insert_dialect(lang);
        let Some(tab) = self.exportable() else {
            self.set_status(tr(Msg::NothingToExport), MessageLevel::Warning);
            return;
        };
        let title = &self.tabs.active().title;
        let stem = Path::new(title)
            .file_stem()
            .map_or_else(|| title.clone(), |s| s.to_string_lossy().into_owned());
        let table = guess_table(&tab.sql, dialect).unwrap_or_else(|| DEFAULT_TABLE.into());
        let st = ExportFormState::new(
            self.export_format,
            &stem,
            !tab.rs.complete && is_rerunnable(&tab.sql, lang),
            table,
            self.export_headers,
            dialect,
            lang == Language::MongoShell,
        );
        self.modal = Some(Modal::Export(st));
    }

    /// Starts `req`, asking first when the destination exists.
    pub(super) fn request_export(&mut self, req: ExportRequest) {
        self.export_format = req.format;
        self.export_headers = req.options.headers;
        if req.path.exists() {
            self.modal = Some(Modal::Confirm {
                title: tr(Msg::ExportTitle).to_string(),
                message: trf(Msg::OverwriteFile, &[("path", &req.path.display())]),
                on_yes: ModalAction::Export(req),
            });
        } else {
            self.start_export(req);
        }
    }

    /// Starts an export job for the result tab shown: its loaded rows are
    /// written by a blocking task, or its statement runs again on a new
    /// connection to the connection that produced it, in the database it
    /// ran in (an error when that connection was deleted). What runs again
    /// is kept in the request ([`ExportRequest::source`]): starting it again
    /// after a password prompt writes that result, whatever the tab shows
    /// by then. While that connection opens, the export dialog shows it
    /// connecting and `Esc` there cancels the export.
    pub(super) fn start_export(&mut self, mut req: ExportRequest) {
        let tab_id = self.tabs.active().id;
        let id = self.next_export + 1;
        let (handle, conn) = match req.scope {
            ExportScope::Loaded => {
                let Some(tab) = self.exportable() else {
                    self.set_status(tr(Msg::NothingToExport), MessageLevel::Warning);
                    return;
                };
                let handle = spawn_file_export(
                    &self.rt,
                    id,
                    req.clone(),
                    tab.rs.columns().to_vec(),
                    tab.rs.rows().to_vec(),
                    self.events.clone(),
                );
                (handle, None)
            }
            ExportScope::All => {
                let source = match req.source.take() {
                    Some(source) => Some(source),
                    // The connection that produced the result, even when
                    // the editor tab moved to another one since.
                    None => self.exportable().map(|tab| QuerySource {
                        connection_id: tab.connection_id.clone().unwrap_or_default(),
                        database: tab.database.clone(),
                        sql: tab.sql.clone(),
                    }),
                };
                let Some(source) = source else {
                    self.set_status(tr(Msg::NothingToExport), MessageLevel::Warning);
                    return;
                };
                let Some(cfg) = self.store.get(&source.connection_id).cloned() else {
                    self.set_status(tr(Msg::UnknownConnection), MessageLevel::Error);
                    return;
                };
                let conn = cfg.id.clone();
                let spec = ConnectSpec {
                    config: cfg,
                    database: source.database.clone(),
                    ctx: self.unattended_ctx(),
                    timeout: self.connect_timeout,
                };
                let sql = source.sql.clone();
                req.source = Some(source);
                let handle =
                    spawn_query_export(&self.rt, id, spec, sql, req.clone(), self.events.clone());
                (handle, Some(conn))
            }
        };
        self.next_export = id;
        if conn.is_some() && self.modal.is_none() {
            self.modal = Some(Modal::Export(ExportFormState::connecting(&req, id)));
        }
        self.exports.insert(
            id,
            RunningExport {
                tab: tab_id,
                handle,
                request: req,
                conn,
                left_out: 0,
            },
        );
        self.set_status(trf(Msg::Exporting, &[("n", &0)]), MessageLevel::Info);
    }

    /// `Esc` in the export dialog while its export connects: cancels that
    /// export (it reports [`ExportEvent::Cancelled`]).
    pub(super) fn cancel_connecting_export(&mut self) {
        if let Some(Modal::Export(st)) = self.modal.take() {
            if let Some(job) = st.connecting.and_then(|id| self.exports.get(&id)) {
                job.handle.cancel();
            }
        }
    }

    /// Closes the export dialog when it shows export `id` connecting.
    fn close_connecting_dialog(&mut self, id: u64) {
        if matches!(&self.modal, Some(Modal::Export(st)) if st.connecting == Some(id)) {
            self.modal = None;
        }
    }

    /// `F9`: cancels the active tab's statement while one executes;
    /// otherwise the tab's exports, if any; otherwise stops a paged result
    /// (or says nothing is running). While the session drains a result, a
    /// run waiting behind the drain is cancelled at once (it never reaches
    /// the server; the worker reports it cancelled) and cancelling the
    /// drain itself is asked, both by the same `F9`.
    pub(super) fn cancel(&mut self) {
        let tab = self.tabs.active_mut();
        if tab.is_draining() {
            if tab.running.is_some() && tab.running != tab.draining {
                if let Some(s) = &tab.session {
                    s.send(SessionCommand::Cancel);
                }
                // Dropped, or cancelled if it already started: either way
                // the run ends after what it reports next.
                if let Some(run) = tab.pending.as_mut() {
                    run.cancel_requested = true;
                }
            }
            // Cancelling the result being drained aborts the transaction.
            self.modal = Some(Modal::Confirm {
                title: tr(Msg::TxCloseTitle).to_string(),
                message: tr(Msg::AbortTxConfirm).to_string(),
                on_yes: ModalAction::AbortTx(tab.id),
            });
            return;
        }
        let tab = self.tabs.active();
        if !tab.is_busy() {
            let tab_id = tab.id;
            let mut cancelled = false;
            for job in self.exports.values() {
                if job.tab == tab_id {
                    job.handle.cancel();
                    cancelled = true;
                }
            }
            if cancelled {
                return;
            }
        }
        self.cancel_run();
    }

    /// The user agreed to cancel the result tab `id` is draining, aborting
    /// its open transaction. The run ends there when it is the one being
    /// drained (a run behind the drain was cancelled by the `F9` that
    /// asked).
    pub(super) fn abort_tx(&mut self, id: u64) {
        let Some(tab) = self.tabs.get_mut(id) else {
            return;
        };
        if let Some(s) = &tab.session {
            s.send(SessionCommand::ConfirmAbortTx);
        }
        if tab.running.is_some() && tab.running == tab.draining {
            if let Some(run) = tab.pending.as_mut() {
                run.cancel_requested = true;
            }
        }
    }

    /// Reacts to an export job's progress or outcome.
    pub(super) fn on_export(&mut self, ev: ExportEvent) {
        match ev {
            ExportEvent::Progress { id, rows } => {
                if self.exports.contains_key(&id) {
                    self.set_status(trf(Msg::Exporting, &[("n", &rows)]), MessageLevel::Info);
                }
            }
            ExportEvent::Connected { id } => {
                self.close_connecting_dialog(id);
                // A password typed for this export works.
                let conn = self.exports.get(&id).and_then(|j| j.conn.clone());
                if let Some(conn) = conn {
                    self.password_verified(&conn);
                }
            }
            ExportEvent::ConnectFailed { id, error } => {
                self.close_connecting_dialog(id);
                let Some(job) = self.exports.remove(&id) else {
                    return;
                };
                if let Some(conn) = &job.conn {
                    self.drop_unverified_password(conn, &error);
                }
                // Cancelled while the attempt was failing anyway, or given
                // up at an SSH question.
                if job.handle.is_cancelled() || error == DbError::Cancelled {
                    self.set_status(tr(Msg::ExportCancelled), MessageLevel::Warning);
                    return;
                }
                if needs_password(&error) {
                    let cfg = job.conn.as_deref().and_then(|c| self.store.get(c)).cloned();
                    if let Some(cfg) = cfg {
                        let action = PendingConnect::Export(job.request);
                        if self.ask_password(&cfg.id, &cfg.name, &error, action) {
                            return;
                        }
                    }
                }
                self.set_status(
                    trf(Msg::ExportFailed, &[("msg", &error.localized())]),
                    MessageLevel::Error,
                );
            }
            ExportEvent::ColumnsLeftOut { id, columns } => {
                if let Some(job) = self.exports.get_mut(&id) {
                    job.left_out = columns;
                }
            }
            ExportEvent::Done { id, rows, path } => {
                self.close_connecting_dialog(id);
                let left_out = self.exports.remove(&id).map_or(0, |j| j.left_out);
                let done = trf(Msg::Exported, &[("n", &rows), ("path", &path.display())]);
                if left_out > 0 {
                    let warning = trf(Msg::ExportColumnsLeftOut, &[("n", &left_out)]);
                    self.set_status(format!("{done}. {warning}"), MessageLevel::Warning);
                } else {
                    self.set_status(done, MessageLevel::Info);
                }
            }
            ExportEvent::Failed { id, message } => {
                self.close_connecting_dialog(id);
                self.exports.remove(&id);
                self.set_status(
                    trf(Msg::ExportFailed, &[("msg", &message)]),
                    MessageLevel::Error,
                );
            }
            ExportEvent::Cancelled { id } => {
                self.close_connecting_dialog(id);
                self.exports.remove(&id);
                self.set_status(tr(Msg::ExportCancelled), MessageLevel::Warning);
            }
        }
    }

    /// Shows and focuses the Result panel (a grid action run from the
    /// palette acts there).
    fn focus_result(&mut self) {
        let shown = self.focus == Focus::Bottom && self.vis.bottom == Some(BottomTab::Result);
        if !shown {
            self.panel(PanelKey::Bottom(BottomTab::Result));
        }
    }

    /// Result: starts editing the grid search (keeping the text of the
    /// previous one, as the Output search does).
    pub(super) fn grid_search_begin(&mut self) {
        self.focus_result();
        if self.shows_plan() {
            return;
        }
        if let Some(t) = self.tabs.active_mut().results.active_mut() {
            t.search.get_or_insert_with(LineInput::default).editing = true;
        }
    }

    /// Whether the grid search of the result tab shown is being edited.
    pub(super) fn grid_searching(&self) -> bool {
        self.tabs
            .active()
            .results
            .active()
            .and_then(|t| t.search.as_ref())
            .is_some_and(|s| s.editing)
    }

    /// Feeds `k` to the grid search input while it is being edited: `Enter`
    /// goes to the first match after the cursor (an empty search is
    /// dropped), `Esc` drops the search. `false` when the key is left to the
    /// caller.
    pub(super) fn grid_search_key(&mut self, k: &KeyEvent) -> bool {
        let Some(t) = self.tabs.active_mut().results.active_mut() else {
            return false;
        };
        let Some(s) = t.search.as_mut() else {
            return false;
        };
        if s.editing {
            t.search_resume = None;
        }
        match s.key(k) {
            InputOutcome::NotHandled => false,
            InputOutcome::Edited => true,
            InputOutcome::Submitted => {
                if s.text.is_empty() {
                    t.search = None;
                } else {
                    self.grid_find(true);
                }
                true
            }
            InputOutcome::Cancelled => {
                t.search = None;
                true
            }
        }
    }

    /// `Esc` with a grid search applied: drops it. `true` when there was
    /// one.
    pub(super) fn clear_grid_search(&mut self) -> bool {
        if self.vis.bottom != Some(BottomTab::Result) {
            return false;
        }
        self.tabs
            .active_mut()
            .results
            .active_mut()
            .is_some_and(|t| t.search.take().is_some())
    }

    /// Result: moves the cursor to the next (or previous) cell matching the
    /// grid search, wrapping around the loaded rows.
    pub(super) fn grid_find(&mut self, forward: bool) {
        self.focus_result();
        if self.shows_plan() {
            return;
        }
        let Some(t) = self.tabs.active_mut().results.active_mut() else {
            return;
        };
        let needle = match &t.search {
            Some(s) if !s.text.is_empty() => fold(&s.text),
            _ => return self.set_status(tr(Msg::GridNoSearch), MessageLevel::Warning),
        };
        let cursor = (t.grid.row, t.grid.col);
        let covered = t
            .search_resume
            .take()
            .filter(|r| r.cursor == cursor && r.forward == forward)
            .map_or(0, |r| r.covered);
        match find_cell_within(&t.rs, cursor, &needle, forward, covered, self.search_budget) {
            FindOutcome::Found((row, col), wrapped) => {
                t.grid.row = row;
                t.grid.col = col;
                // In visual mode the jump extends the selection, as in vim.
                if t.grid.visual.is_none() {
                    t.grid.anchor = None;
                }
                if wrapped {
                    self.set_status(tr(Msg::VimSearchWrapped), MessageLevel::Info);
                }
            }
            FindOutcome::NotFound => self.set_status(tr(Msg::GridNoMatch), MessageLevel::Warning),
            FindOutcome::Budget(covered) => {
                t.search_resume = Some(SearchResume {
                    cursor,
                    forward,
                    covered,
                });
                self.set_status(tr(Msg::GridSearchContinues), MessageLevel::Info);
            }
        }
    }

    /// Sets how many cells one grid search press looks at (a small value
    /// lets tests exercise the pause on tiny results).
    pub fn set_search_budget(&mut self, cells: usize) {
        self.search_budget = cells.max(1);
    }

    fn nothing_to_copy(&mut self) {
        self.set_status(tr(Msg::NothingToCopy), MessageLevel::Warning);
    }

    /// Result: shows the result tab shown as text, or as the grid again
    /// (nothing on a plan, which has its own text). MongoDB rows read as
    /// documents, the others as the JSON export's objects. Showing the
    /// text ends the grid's visual mode.
    pub(super) fn toggle_result_text(&mut self) {
        let flavor = match self.active_language() {
            Language::MongoShell => TextFlavor::Documents,
            Language::Sql(_) => TextFlavor::Rows,
        };
        let Some(t) = self.tabs.active_mut().results.active_mut() else {
            return;
        };
        if t.plan.is_some() {
            return;
        }
        t.text = match t.text {
            Some(_) => None,
            None => {
                if let Some(s) = t.search.as_mut() {
                    s.editing = false;
                }
                // The text has no cells to select: a visual selection ends.
                t.grid.leave_visual();
                Some(TextView::new(flavor))
            }
        };
    }

    /// Whether the result tab shown is in the text view.
    pub(super) fn shows_text(&self) -> bool {
        self.tabs
            .active()
            .results
            .active()
            .is_some_and(|t| t.plan.is_none() && t.text.is_some())
    }

    /// In the text view the grid's own actions (`a` is one of them) only
    /// say how to get back to the grid; returns whether `a` was stopped.
    pub(super) fn grid_only_in_text(&mut self, a: Action) -> bool {
        if !GRID_ONLY.contains(&a) || !self.shows_text() {
            return false;
        }
        self.say_grid_only();
        true
    }

    /// Says that what was asked works in the grid, and which key goes back
    /// to it.
    pub(super) fn say_grid_only(&mut self) {
        let key = self.bindings.key_hint(Action::ResultText);
        self.set_status(
            trf(Msg::ResultTextGridOnly, &[("key", &key)]),
            MessageLevel::Warning,
        );
    }

    /// Result, text view: copies the whole text.
    /// Like the grid's copy, it stops past [`App::copy_cap`].
    fn copy_result_text(&mut self) {
        let cap = self.copy_cap();
        let text = self.tabs.active_mut().results.active_mut().and_then(|t| {
            let view = t.text.as_mut()?;
            view.sync(&t.rs);
            let lines = view.line_count();
            (lines > 0).then(|| view.full_text_within(&t.rs, cap).map(|text| (text, lines)))
        });
        match text {
            Some(Some((text, lines))) => {
                self.copy_saying(text, trf(Msg::CopiedText, &[("n", &lines)]));
            }
            Some(None) => self.set_status(tr(Msg::ClipboardTooLarge), MessageLevel::Warning),
            None => self.nothing_to_copy(),
        }
    }
}

/// The result actions that need the grid (see [`App::grid_only_in_text`]).
const GRID_ONLY: [Action; 7] = [
    Action::ResultSearch,
    Action::ResultNextMatch,
    Action::ResultPrevMatch,
    Action::ViewCell,
    Action::ResultSelectAll,
    Action::ResultSelectColumn,
    Action::CopyAs,
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sql::Dialect;

    #[test]
    fn format_range_stops_when_over_budget() {
        let columns = vec![Column {
            name: "a".into(),
            type_name: String::new(),
        }];
        let rows = vec![vec![Value::Text("x".repeat(100))]; 10_000];
        let opts = ExportOptions {
            headers: true,
            table: "t".into(),
            dialect: Dialect::Generic,
            documents: false,
        };
        for f in Format::ALL {
            assert_eq!(
                format_range(f, &opts, &columns, &rows, 0..1, 1_000),
                None,
                "{f:?}"
            );
        }
        let small = format_range(Format::Csv, &opts, &columns, &rows[..2], 0..1, 10_000).unwrap();
        assert_eq!(small.lines().count(), 3);
    }
}
