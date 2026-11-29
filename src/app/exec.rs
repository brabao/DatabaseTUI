//! Running statements: execute/cancel/fetch-more and the tab workers' events.

use std::time::{Duration, Instant};

use crossterm::event::KeyEvent;
use jiff::Timestamp;

use super::layout::{compute, BottomTab};
use super::tabs::{EditorTab, Outcome, PendingRun};
use super::App;
use crate::db::types::StatementKind;
use crate::db::worker::{spawn_session, SessionCommand, SessionEvent, SessionId, PAGE_SIZE};
use crate::db::DbError;
use crate::i18n::{tr, Msg};
use crate::output::{NewEntry, RunStatus};
use crate::result::{GridOutcome, ResultSet};
use crate::sql::{split_statements, statement_at, Dialect};
use crate::ui::result_panel::page_height;
use crate::ui::statusbar::MessageLevel;

/// Statements to run for the active editor state: the selection split into
/// statements, or the statement under the cursor.
fn statements_to_run(tab: &EditorTab, dialect: Dialect) -> Vec<String> {
    let buf = &tab.buffer;
    let text = buf.text();
    match buf.selection() {
        Some((a, b)) => {
            let (x, y) = (buf.byte_offset(a), buf.byte_offset(b));
            let sel = &text[x.min(y)..x.max(y)];
            split_statements(sel, dialect)
                .into_iter()
                .map(|r| sel[r].to_string())
                .collect()
        }
        None => statement_at(&text, buf.byte_offset(buf.cursor()), dialect)
            .map(|r| vec![text[r].to_string()])
            .unwrap_or_default(),
    }
}

impl App {
    /// Runs the selection or the statement under the cursor on the active tab.
    pub(super) fn execute(&mut self) {
        let Some(conn_id) = self.tabs.active().connection_id.clone() else {
            self.open_picker(true);
            return;
        };
        let Some(cfg) = self.store.get(&conn_id).cloned() else {
            self.tabs.active_mut().connection_id = None;
            self.set_status(tr(Msg::UnknownConnection), MessageLevel::Error);
            return;
        };
        let dialect = Dialect::for_kind(cfg.kind);
        let statements = statements_to_run(self.tabs.active(), dialect);
        if statements.is_empty() {
            self.set_status(tr(Msg::NoStatement), MessageLevel::Warning);
            return;
        }
        let new_session = self
            .tabs
            .active()
            .session
            .is_none()
            .then(|| self.next_session_id());
        self.next_run += 1;
        let run_id = self.next_run;
        let tab = self.tabs.active_mut();
        if let Some(id) = new_session {
            tab.session = Some(spawn_session(
                &self.rt,
                id,
                cfg.clone(),
                self.session_tx.clone(),
            ));
        }
        if tab.running.is_some() {
            // The worker reports the old run's outcome (or discards a page
            // that was already recorded when it was first shown).
            tab.supersede();
        }
        if let Some(s) = &tab.session {
            s.send(SessionCommand::Execute {
                run_id,
                statements: statements.clone(),
            });
        }
        tab.running = Some(run_id);
        tab.fetching = false;
        tab.pending = Some(PendingRun::new(
            run_id,
            cfg.id.clone(),
            cfg.name.clone(),
            dialect,
            &statements,
        ));
        if self.vis.bottom.is_none() {
            self.vis.bottom = Some(BottomTab::Result);
        }
    }

    /// Cancels the active tab's run. When rows are already on screen this
    /// means "stop fetching": the rows stay, the result is marked stopped
    /// (still partial) and the run's final `Failed { Cancelled }` only
    /// reaches the history.
    pub(super) fn cancel_run(&mut self) {
        let tab = self.tabs.active_mut();
        let (Some(s), Some(_)) = (&tab.session, tab.running) else {
            self.set_status(tr(Msg::NothingRunning), MessageLevel::Info);
            return;
        };
        s.send(SessionCommand::Cancel);
        let rows_shown = tab
            .result
            .as_ref()
            .is_some_and(|rs| !rs.columns.is_empty() && !rs.rows.is_empty() && rs.can_fetch_more());
        if rows_shown {
            if let Some(rs) = tab.result.as_mut() {
                rs.stopped = true;
            }
            tab.supersede();
            self.set_status(tr(Msg::RunCancelled), MessageLevel::Warning);
        }
    }

    /// Asks the active tab's worker for the next page, once per full page.
    fn fetch_more(&mut self) {
        let tab = self.tabs.active_mut();
        if !tab.page_pending() {
            return;
        }
        if let Some(s) = &tab.session {
            s.send(SessionCommand::FetchMore);
            tab.fetching = true;
        }
    }

    /// Sends a history entry to the writer task.
    fn record(&mut self, e: NewEntry) {
        if let Some(tx) = &self.history {
            if tx.send(e).is_err() {
                self.history = None;
            }
        }
    }

    /// Closes the workers of the tabs matching `which`, recording the
    /// statements they interrupt (the worker reports nothing after `Close`).
    /// Every session close goes through here.
    pub(super) fn close_sessions(&mut self, which: impl Fn(&EditorTab) -> bool) {
        let entries: Vec<NewEntry> = self
            .tabs
            .iter_mut()
            .filter(|t| which(t))
            .flat_map(EditorTab::close_session)
            .collect();
        for e in entries {
            self.record(e);
        }
    }

    pub(super) fn grid_key(&mut self, k: KeyEvent) {
        let h = page_height(compute(self.area, &self.vis).bottom.unwrap_or_default());
        let tab = self.tabs.active_mut();
        let Some(rs) = tab.result.as_ref() else {
            return;
        };
        if tab.grid.handle_key(rs, k, h) == GridOutcome::NeedMore {
            self.fetch_more();
        }
    }

    pub(super) fn output_key(&mut self, k: KeyEvent) {
        self.output.handle_key(k);
    }

    /// Output: switch the history filter (all / the tab's connection).
    pub(super) fn output_filter(&mut self) {
        let current = self.tabs.active().connection_id.clone();
        self.output.toggle_filter(current.as_deref());
    }

    /// Output: open the selected entry's SQL in a new console, on its
    /// connection when that still exists.
    pub(super) fn output_reopen(&mut self) {
        let Some((sql, conn)) = self
            .output
            .visible()
            .get(self.output.selected)
            .map(|e| (e.sql.clone(), e.connection_id.clone()))
        else {
            return;
        };
        self.tabs.open_console_with(&sql);
        let conn = Some(conn).filter(|c| self.store.get(c).is_some());
        self.tabs.active_mut().connection_id = conn;
        self.focus = super::layout::Focus::Editor;
    }

    /// Routes a worker event to the metadata worker or the tab that owns it.
    pub(super) fn on_session(&mut self, id: SessionId, ev: SessionEvent) {
        if let Some(conn) = self.meta_conn(id) {
            self.on_meta_event(&conn, ev);
            return;
        }
        let Some(tab) = self.tabs.by_session(id) else {
            return; // the tab was closed
        };
        let (entries, status) = on_tab_event(tab, ev);
        for e in entries {
            self.record(e);
        }
        if let Some((msg, level)) = status {
            self.set_status(msg, level);
        }
    }
}

type Status = Option<(String, MessageLevel)>;

/// Applies a worker event to its tab; returns the history entries to record
/// and a status message to show.
fn on_tab_event(tab: &mut EditorTab, ev: SessionEvent) -> (Vec<NewEntry>, Status) {
    match ev {
        SessionEvent::ConnectFailed(e) => connect_failed(tab, &e),
        ev => {
            let (entry, status) = statement_event(tab, ev);
            (entry.into_iter().collect(), status)
        }
    }
}

/// The worker could not connect and has stopped: every run sent to it fails
/// with the connection error, recorded on its first statement (the others
/// never started). The next execution reconnects.
fn connect_failed(tab: &mut EditorTab, e: &DbError) -> (Vec<NewEntry>, Status) {
    let msg = e.localized();
    let runs = tab.pending.take().into_iter().chain(tab.stale.drain(..));
    let entries = runs
        .filter_map(|mut run| {
            let o = Outcome {
                kind: run.kind(0),
                status: RunStatus::Error,
                rows: None,
                partial: false,
                elapsed: Duration::ZERO,
                error: Some(msg.clone()),
            };
            run.record(0, o)
        })
        .collect();
    tab.session = None;
    tab.running = None;
    tab.fetching = false;
    tab.result = Some(failed_result(msg.clone(), None));
    (entries, Some((msg, MessageLevel::Error)))
}

/// Applies a statement event (anything but `ConnectFailed`) to its tab.
fn statement_event(tab: &mut EditorTab, ev: SessionEvent) -> (Option<NewEntry>, Status) {
    let current = |tab: &EditorTab, run_id: u64| tab.running == Some(run_id);
    match ev {
        // `ConnectFailed` is handled by `connect_failed`.
        SessionEvent::Connected { .. }
        | SessionEvent::Metadata { .. }
        | SessionEvent::ConnectFailed(_) => (None, None),
        SessionEvent::Started { run_id, index, .. } => {
            if let Some(run) = tab.run_mut(run_id) {
                run.current = Some(index);
                run.rows_seen = 0;
                if let Some(st) = run.statements.get_mut(index) {
                    st.at = Some(Timestamp::now());
                    st.started = Some(Instant::now());
                }
            }
            if current(tab, run_id) {
                let mut rs = ResultSet::new(Vec::new());
                rs.complete = false;
                tab.result = Some(rs);
                tab.grid = Default::default();
                tab.fetching = false;
            }
            (None, None)
        }
        SessionEvent::Columns { run_id, columns } => {
            if current(tab, run_id) {
                tab.result = Some(ResultSet::new(columns));
                tab.grid = Default::default();
            }
            (None, None)
        }
        SessionEvent::Rows {
            run_id,
            rows,
            complete,
        } => {
            // A query is recorded when its first page is shown (R13): the
            // loaded count, marked partial. Counted for superseded runs too,
            // whose quietly discarded page would otherwise never be recorded.
            let n = rows.len() as u64;
            let first_page = tab.run_mut(run_id).and_then(|run| {
                run.rows_seen += n;
                let i = run.current?;
                if complete || run.rows_seen < PAGE_SIZE as u64 {
                    return None;
                }
                let o = Outcome {
                    kind: run.kind(i),
                    status: RunStatus::Ok,
                    rows: Some(run.rows_seen),
                    partial: true,
                    elapsed: run.elapsed(i),
                    error: None,
                };
                run.record(i, o)
            });
            if current(tab, run_id) {
                if let Some(rs) = tab.result.as_mut() {
                    rs.push_rows(rows, complete);
                }
                // A page is over when it is full or the result ended.
                if tab
                    .result
                    .as_ref()
                    .is_some_and(|rs| rs.complete || rs.rows.len() % PAGE_SIZE == 0)
                {
                    tab.fetching = false;
                }
            }
            (first_page, None)
        }
        SessionEvent::Done {
            run_id,
            index,
            summary,
            elapsed,
            rows_fetched,
        } => {
            let rows = match summary.kind {
                StatementKind::Select => Some(rows_fetched),
                _ => summary.rows_affected,
            };
            let o = Outcome {
                kind: summary.kind,
                status: RunStatus::Ok,
                rows,
                partial: false,
                elapsed,
                error: None,
            };
            // `None` when its first page was already recorded.
            let e = tab.run_mut(run_id).and_then(|run| run.record(index, o));
            if current(tab, run_id) {
                if let Some(rs) = tab.result.as_mut() {
                    rs.summary = Some(summary);
                    rs.elapsed = Some(elapsed);
                    // Nothing more will come for this statement. A query
                    // whose rows did not all arrive (cut short because later
                    // statements followed) stays partial.
                    if rs.columns.is_empty() || rs.complete {
                        rs.complete = true;
                    } else {
                        rs.stopped = true;
                    }
                }
            }
            finish_statement(tab, run_id, index, false);
            (e, None)
        }
        SessionEvent::Failed {
            run_id,
            index,
            error,
            elapsed,
        } => {
            let cancelled = error == DbError::Cancelled;
            let msg = error.localized();
            let e = tab.run_mut(run_id).and_then(|run| {
                let (status, error) = if cancelled {
                    (RunStatus::Cancelled, None)
                } else {
                    (RunStatus::Error, Some(msg.clone()))
                };
                let o = Outcome {
                    kind: run.kind(index),
                    status,
                    rows: None,
                    partial: false,
                    elapsed,
                    error,
                };
                run.record(index, o)
            });
            let mut status = None;
            if current(tab, run_id) {
                tab.result = Some(failed_result(msg.clone(), Some(elapsed)));
                status = Some(if cancelled {
                    (msg, MessageLevel::Warning)
                } else {
                    (msg, MessageLevel::Error)
                });
            }
            finish_statement(tab, run_id, index, true);
            (e, status)
        }
    }
}

/// A finished result holding an error; never asks for more rows.
fn failed_result(msg: String, elapsed: Option<Duration>) -> ResultSet {
    let mut rs = ResultSet::new(Vec::new());
    rs.error = Some(msg);
    rs.elapsed = elapsed;
    rs.complete = true;
    rs
}

/// Forgets a run once its last statement (or a failing one) has reported.
fn finish_statement(tab: &mut EditorTab, run_id: u64, index: usize, failed: bool) {
    let last = |run: &PendingRun| failed || index + 1 >= run.statements.len();
    if tab.running == Some(run_id) {
        if tab.pending.as_ref().is_none_or(last) {
            tab.running = None;
            tab.pending = None;
            tab.fetching = false;
        }
    } else if let Some(i) = tab.stale.iter().position(|r| r.run_id == run_id) {
        if last(&tab.stale[i]) {
            tab.stale.remove(i);
        }
    }
}
