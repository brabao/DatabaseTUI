//! Running statements: execute/cancel/fetch-more and the tab workers' events.

use std::ops::Range;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use jiff::Timestamp;

use super::history::HistoryCommand;
use super::layout::{compute, BottomTab, Focus};
use super::nav::NavInput;
use super::tabs::{EditorTab, Outcome, PendingRun, TabQuestion};
use super::tx::TxNews;
use super::{App, Control, PendingConnect};
use crate::config::connections::ConnectionConfig;
use crate::config::settings::InsideStatement;
use crate::db::types::{DriverKind, Product, ServerVersion, StatementKind, TxState};
use crate::db::worker::{
    spawn_session, RunKind, SessionCommand, SessionEvent, SessionId, SessionSpec, TxOp, PAGE_SIZE,
};
use crate::db::DbError;
use crate::editor::{Buffer, Pos, RunMark};
use crate::i18n::{tr, trf, Msg};
use crate::lang::{split_statements, Language};
use crate::mongo::sql::{self, Mistake};
use crate::output::{may_have_stayed, outcome_text, EntryUpdate, NewEntry, RunSource, RunStatus};
use crate::result::{GridOutcome, GridState, GridVisual, ResultSet};
use crate::result_text::{TextFlavor, TextView};
use crate::sql::params::{BoundParams, Origin, RunParams};
use crate::sql::safety::{destructive, DestructiveReason};
use crate::sql::{is_explain, parts_at, Dialect};
use crate::ssh::ConnectStage;
use crate::ui::modal::{statement_start, OpNotes, RunPartItem, RunPartState};
use crate::ui::result_panel::page_height;
use crate::ui::statusbar::MessageLevel;

/// A part of a statement chosen in the
/// [`Modal::RunPart`](crate::ui::modal::Modal::RunPart): its text and its
/// byte offset in the buffer.
pub(super) type ChosenPart = (String, usize);

/// What the Run does with the active editor state.
#[derive(Debug)]
enum ToRun {
    /// Runs these statements, each with its byte offset in the buffer.
    Run(Vec<(String, usize)>),
    /// Asks which of these parts of the statement under the cursor runs
    /// (innermost first; the last is the whole statement).
    Ask(Vec<RunPartItem>),
}

/// Statements to run for the active editor state: `part` while the buffer
/// still holds its text at its offset; else the selection (vim's visual
/// one included, see [`EditorTab::run_selection`]) split into statements;
/// else the statement under the cursor (found with the tab's token cache,
/// synced here) or, with the cursor inside a subquery or a CTE body, the
/// part `mode` picks, or the question which. Each comes with its byte
/// offset in the buffer's text (for a selection, where the selection
/// starts plus the statement's offset in it).
fn statements_to_run(
    tab: &mut EditorTab,
    lang: Language,
    mode: InsideStatement,
    part: Option<&ChosenPart>,
) -> ToRun {
    if let Some((sql, offset)) = part {
        if tab
            .buffer
            .slice_bytes(*offset..offset.saturating_add(sql.len()))
            == *sql
        {
            return ToRun::Run(vec![(sql.clone(), *offset)]);
        }
    }
    if let Some((sel, start)) = tab.run_selection() {
        return ToRun::Run(
            split_statements(&sel, lang)
                .into_iter()
                .map(|r| (sel[r.clone()].to_string(), start + r.start))
                .collect(),
        );
    }
    tab.sync_tokens(lang);
    let buf = &tab.buffer;
    let cursor = buf.byte_offset(buf.cursor());
    let Some(r) = tab.tokens.statement_at(buf, cursor) else {
        return ToRun::Run(Vec::new());
    };
    let stmt = buf.slice_bytes(r.clone());
    if mode == InsideStatement::Largest {
        return ToRun::Run(vec![(stmt, r.start)]);
    }
    // Parts (subqueries, CTE bodies) are an SQL feature.
    let Some(dialect) = lang.sql_dialect() else {
        return ToRun::Run(vec![(stmt, r.start)]);
    };
    let parts = parts_at(&stmt, cursor.saturating_sub(r.start), dialect);
    match (parts.first(), mode) {
        (None, _) => ToRun::Run(vec![(stmt, r.start)]),
        (Some(p), InsideStatement::Smallest) => ToRun::Run(vec![(
            stmt[p.range.clone()].to_string(),
            r.start + p.range.start,
        )]),
        _ => ToRun::Ask(
            parts
                .iter()
                .map(|p| {
                    RunPartItem::new(
                        &stmt[p.range.clone()],
                        r.start + p.range.start,
                        p.cte.as_deref(),
                    )
                })
                .chain(std::iter::once(RunPartItem::new(&stmt, r.start, None)))
                .collect(),
        ),
    }
}

/// Where the error of statement `sql` is in `buf`: `error_pos` (a byte
/// offset in `sql`; `None`, the start of the statement) from where the
/// statement is. That is `offset` (its byte offset when it ran) when the
/// text there still starts with `sql`; otherwise, when `search` allows it,
/// the first occurrence of `sql` in the buffer. `None` when the statement
/// is not found.
pub(super) fn error_cursor(
    buf: &Buffer,
    sql: &str,
    offset: Option<usize>,
    error_pos: Option<usize>,
    search: bool,
) -> Option<Pos> {
    // Only the statement's own bytes, unless it has to be searched for.
    let still_there = offset.filter(|&o| buf.slice_bytes(o..o.saturating_add(sql.len())) == sql);
    let start = match still_there {
        Some(o) => o,
        None if search => buf.text().find(sql)?,
        None => return None,
    };
    let within = error_pos.unwrap_or(0).min(sql.len());
    Some(buf.pos_at_byte(start + within))
}

/// A run's statements with their parameters filled in and their offsets,
/// each one's [`Origin`] when it had parameters, and the values used.
type ParamsFilled = (
    Vec<(String, usize)>,
    Vec<Option<Origin>>,
    Option<BoundParams>,
);

/// What the user already agreed to for a run of the active tab, so
/// [`App::run_active`] does not ask it again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct RunConsent {
    /// The statements accepted on the production confirmation
    /// ([`Modal::ConfirmDestructive`](crate::ui::modal::Modal::ConfirmDestructive)):
    /// a run of exactly these does not ask; any other run does.
    pub destructive: Option<Vec<String>>,
    /// The statements accepted on the EXPLAIN ANALYZE confirmation
    /// ([`Modal::ConfirmAnalyze`](crate::ui::modal::Modal::ConfirmAnalyze)),
    /// likewise.
    pub analyze: Option<Vec<String>>,
    /// Cancelling the statement running inside an open transaction, which
    /// may abort it (every engine but MySQL and MariaDB, see
    /// [`App::run_active`]).
    pub aborting_tx: bool,
    /// The values typed in the [`Modal::Params`](crate::ui::modal::Modal::Params)
    /// for the parameters of a run of exactly its statements.
    pub params: Option<BoundParams>,
    /// The part of the statement chosen in the
    /// [`Modal::RunPart`](crate::ui::modal::Modal::RunPart): the run runs
    /// it, while the buffer still holds it, without asking again.
    pub part: Option<ChosenPart>,
}

impl RunConsent {
    /// The consent of a run of `kind` whose confirmation (the one `kind`
    /// asks, if any) accepted the statements `confirmed`.
    pub(super) fn accepted(
        kind: RunKind,
        confirmed: Option<Vec<String>>,
        aborting_tx: bool,
        params: Option<BoundParams>,
        part: Option<ChosenPart>,
    ) -> RunConsent {
        match kind {
            RunKind::Query => RunConsent {
                destructive: confirmed,
                analyze: None,
                aborting_tx,
                params,
                part,
            },
            RunKind::Explain { .. } => RunConsent {
                destructive: None,
                analyze: confirmed,
                aborting_tx,
                params,
                part,
            },
        }
    }

    /// The statements already accepted by the confirmation a run of `kind`
    /// asks, if they are exactly `statements`.
    fn confirmed(self, kind: RunKind, statements: &[String]) -> Option<Vec<String>> {
        match kind {
            RunKind::Query => self.destructive,
            RunKind::Explain { analyze: true } => self.analyze,
            // A plain EXPLAIN runs nothing: it never asks.
            RunKind::Explain { analyze: false } => None,
        }
        .filter(|c| c == statements)
    }
}

/// The destructive statements of `statements` (under `dialect`), as the
/// [`Modal::ConfirmDestructive`](crate::ui::modal::Modal::ConfirmDestructive)
/// lists them.
fn destructive_items(statements: &[String], dialect: Dialect) -> Vec<(String, DestructiveReason)> {
    statements
        .iter()
        .filter_map(|s| destructive(s, dialect).map(|r| (statement_start(s, dialect), r)))
        .collect()
}

/// Why `script`, a statement of a MongoDB tab that is not one of SQL, has no JavaScript to show:
/// it is JavaScript already, unless it was meant as SQL.
fn no_generated_javascript(script: &str) -> String {
    let code = &script[sql::start_of_code(script)..];
    let already = trf(Msg::AlreadyJavaScript, &[("part", &sql::part(code))]);
    if code.trim_end().eq_ignore_ascii_case("select") {
        return trf(Msg::SqlSelectAlone, &[("error", &already)]);
    }
    match sql::mistake(script) {
        Some(Mistake::NoBlank) => trf(Msg::SqlSelectSpace, &[("error", &already)]),
        Some(Mistake::NotSelect(word)) => trf(Msg::SqlInsteadOfOther, &[("part", &word)]),
        None => already,
    }
}

impl App {
    /// Runs the selection or the statement under the cursor on the active tab.
    pub(super) fn execute(&mut self) {
        self.run_active(RunConsent::default(), RunKind::Query);
    }

    /// Runs (`kind` [`RunKind::Query`]) or explains the selection or the
    /// statement under the cursor on the active tab, with what the user
    /// already agreed to. The checks, in order: a Commit/Rollback awaited
    /// refuses the run; a statement that is already an EXPLAIN is not
    /// explained; what the run does may ask first: on a production
    /// connection, destructive statements to run
    /// ([`Modal::ConfirmDestructive`](crate::ui::modal::Modal::ConfirmDestructive)),
    /// and on any connection, statements that write to explain with
    /// ANALYZE ([`Modal::ConfirmAnalyze`](crate::ui::modal::Modal::ConfirmAnalyze),
    /// which takes the production one's place); a new run that would
    /// cancel a statement running inside an open transaction asks next:
    /// that aborts it on PostgreSQL, and on SQLite interrupting a write
    /// rolls the whole transaction back (MySQL and MariaDB undo only the
    /// statement, so they do not ask; nor does cancelling an EXPLAIN,
    /// which leaves the transaction as it was). The question about what the run
    /// does comes first: the other one is about the state of the session
    /// when it starts, which may change while the first dialog is open
    /// (it is looked at afresh after it). Without a connection, the
    /// picker opens and the run follows the choice.
    pub(super) fn run_active(&mut self, mut consent: RunConsent, kind: RunKind) {
        if self.tx_waits_on(self.tabs.active().id, super::tx::TxTarget::Editor) {
            // Its Commit/Rollback is queued: a run would come first.
            self.refuse_while_busy();
            return;
        }
        let Some(conn_id) = self.tabs.active().connection_id.clone() else {
            self.open_picker(Some(kind));
            return;
        };
        let Some(cfg) = self.store.get(&conn_id).cloned() else {
            self.tabs.active_mut().connection_id = None;
            self.tabs.active_mut().database = None;
            self.set_status(tr(Msg::UnknownConnection), MessageLevel::Error);
            return;
        };
        let lang = self.language_of(self.tabs.active().id);
        // Parameters, EXPLAIN detection and the destructive/ANALYZE
        // confirmations are SQL features: without a dialect they are skipped
        // (a MongoDB explain runs only reads, and refuses the rest).
        let dialect = lang.sql_dialect();
        let part = consent.part.take();
        let mode = self.execution.inside_statement;
        let located = match statements_to_run(self.tabs.active_mut(), lang, mode, part.as_ref()) {
            ToRun::Run(located) => located,
            ToRun::Ask(items) => {
                self.modal = Some(super::Modal::RunPart(RunPartState {
                    tab: self.tabs.active().id,
                    kind,
                    items,
                    selected: 0,
                }));
                return;
            }
        };
        // Only a part that still holds goes on with the run.
        let part = part.filter(|p| located.len() == 1 && located[0] == *p);
        let statements: Vec<String> = located.iter().map(|(sql, _)| sql.clone()).collect();
        if statements.is_empty() {
            self.set_status(tr(Msg::NoStatement), MessageLevel::Warning);
            return;
        }
        // Where each statement is written (before its parameters are
        // filled in): the gutter marks them there.
        let spans: Vec<Range<usize>> = located
            .iter()
            .map(|(sql, at)| *at..at + sql.len())
            .collect();
        // The parameters come first: everything after (the checks, the
        // confirmations, the run) is about the statements with their values.
        let params = consent.params.take();
        let filled = match dialect {
            Some(d) => self.fill_params(&cfg, d, kind, located, statements, params),
            None => {
                let none = vec![None; located.len()];
                Some((located, none, None))
            }
        };
        let Some((located, origins, params)) = filled else {
            // The values come back with the part to run.
            if let Some(super::Modal::Params(st)) = self.modal.as_mut() {
                st.part = part;
            }
            return;
        };
        let statements: Vec<String> = located.iter().map(|(sql, _)| sql.clone()).collect();
        if kind != RunKind::Query
            && dialect.is_some_and(|d| statements.iter().any(|s| is_explain(s, d)))
        {
            let key = self.bindings.key_hint(super::keys::Action::Run);
            self.set_status(
                trf(Msg::AlreadyExplain, &[("key", &key)]),
                MessageLevel::Warning,
            );
            return;
        }
        // A confirmation holds only for the statements it listed (the
        // editor may have changed since, e.g. a late paste).
        let aborting_tx = consent.aborting_tx;
        let confirmed = consent.confirmed(kind, &statements);
        if confirmed.is_none() {
            let asked = match (dialect, kind) {
                (None, _) => false,
                (Some(d), RunKind::Query) => self.ask_destructive(&cfg, d, &statements),
                (Some(d), RunKind::Explain { analyze: true }) => {
                    self.ask_analyze(&cfg, d, &statements)
                }
                (Some(_), RunKind::Explain { analyze: false }) => false,
            };
            if asked {
                self.confirming_params = params;
                self.confirming_part = part;
                return;
            }
        }
        let tab = self.tabs.active();
        if !aborting_tx
            && !matches!(cfg.kind, DriverKind::Mysql | DriverKind::Mariadb)
            && tab.session.is_some()
            && tab.tx == TxState::Open
            && tab.is_busy()
            && !tab.runs_explain()
        {
            // The new run would cancel the running statement, which
            // aborts the transaction (PostgreSQL `TX!`; SQLite rolls it
            // back when the statement is a write; MongoDB `TX!`, when it
            // interrupts an operation in it). Not an EXPLAIN's: the
            // network drivers run it under a savepoint that the cancel
            // goes back to, SQLite's EXPLAIN QUERY PLAN writes nothing and
            // MongoDB's runs outside the transaction.
            self.modal = Some(super::Modal::Confirm {
                title: tr(Msg::TxCloseTitle).to_string(),
                message: tr(Msg::RerunAbortsTx).to_string(),
                on_yes: crate::ui::modal::ModalAction::RunAbortingTx {
                    tab: tab.id,
                    kind,
                    confirmed,
                    params,
                    part,
                },
            });
            return;
        }
        let mode = self.wanted_tx_mode(tab);
        let new_session = tab.session.is_none().then(|| self.next_session_id());
        self.next_run += 1;
        let run_id = self.next_run;
        let ctx = self.connect_ctx();
        let tab = self.tabs.active_mut();
        if let Some(id) = new_session {
            let spec = SessionSpec {
                config: cfg.clone(),
                database: tab.database.clone(),
                ctx,
                timeout: self.connect_timeout,
                mode,
                read_only: false,
                agent: false,
            };
            tab.session = Some(spawn_session(&self.rt, id, spec, self.session_tx.clone()));
            tab.connecting = true;
            tab.connecting_via = None;
            tab.connecting_hop = None;
        }
        // A query's pending page is discarded quietly by the worker: its
        // entry gets the rows loaded so far now.
        let page_update = pending_page_update(tab);
        let evicted = if tab.running.is_some() {
            // The worker reports the old run's outcome.
            tab.supersede()
        } else {
            Vec::new()
        };
        if let Some(s) = &tab.session {
            s.send(match kind {
                RunKind::Query => SessionCommand::Execute { run_id, statements },
                RunKind::Explain { analyze } => SessionCommand::Explain {
                    run_id,
                    statements,
                    analyze,
                },
            });
        }
        tab.running = Some(run_id);
        tab.last_run = run_id;
        // A drain goes on: the new run waits behind it.
        tab.confirmed_run = confirmed;
        tab.run_params = params;
        tab.run_part = part;
        tab.fetching = false;
        // The new run's results replace every result tab.
        tab.results.clear();
        let mut run = PendingRun::new(
            run_id,
            tab.key.clone(),
            cfg.id.clone(),
            cfg.name.clone(),
            lang,
            &located,
        );
        run.buffer_version = tab.buffer.version();
        for (st, origin) in run.statements.iter_mut().zip(origins) {
            st.origin = origin;
        }
        run.kind = kind;
        run.database = tab
            .session_database
            .clone()
            .or_else(|| tab.database.clone());
        let count = run.statements.len();
        tab.pending = Some(run);
        if spans.len() == count {
            tab.mark_run(run_id, &spans);
        } else {
            tab.clear_run_marks();
        }
        if let Some(c) = page_update {
            self.send_history(c);
        }
        for e in evicted {
            self.record(e);
        }
        if self.vis.bottom.is_none() {
            self.vis.bottom = Some(BottomTab::Result);
        }
    }

    /// The statements of a run (`located`, as written, with their offsets)
    /// with their parameters filled in, each with its [`Origin`] when it had
    /// any, and the values used. With parameters in the formats `cfg`'s
    /// engine reads and no values for exactly these statements (`params`),
    /// opens the [`Modal::Params`](crate::ui::modal::Modal::Params) (with
    /// the values typed last) and gives `None`: the run waits for it.
    fn fill_params(
        &mut self,
        cfg: &ConnectionConfig,
        dialect: Dialect,
        kind: RunKind,
        located: Vec<(String, usize)>,
        statements: Vec<String>,
        params: Option<BoundParams>,
    ) -> Option<ParamsFilled> {
        let formats = self.parameter_settings.formats_for(cfg.kind);
        let found = RunParams::scan(&statements, dialect, formats);
        if found.is_empty() {
            let none = vec![None; located.len()];
            return Some((located, none, None));
        }
        let Some(bound) = params.filter(|p| p.statements == statements) else {
            let fields = found
                .labels
                .iter()
                .map(|l| {
                    let value = self.param_memory.get(l).cloned().unwrap_or_default();
                    (l.clone(), value)
                })
                .collect();
            self.modal = Some(super::Modal::Params(crate::ui::modal::ParamsState {
                tab: self.tabs.active().id,
                kind,
                statements,
                fields,
                focus: 0,
                part: None,
            }));
            return None;
        };
        let (filled, origins): (Vec<_>, Vec<_>) = found
            .substitute(&statements, &bound.values)
            .into_iter()
            .zip(&located)
            .map(|((sql, origin), (_, offset))| ((sql, *offset), origin))
            .unzip();
        Some((filled, origins, Some(bound)))
    }

    /// The [`Modal::Params`](crate::ui::modal::Modal::Params) was sent:
    /// remembers its values (for the next time they are asked) and runs its
    /// tab with them, when it is still the active one.
    pub(super) fn run_with_params(&mut self) {
        let Some(super::Modal::Params(st)) = self.modal.take() else {
            return;
        };
        self.param_memory
            .extend(st.fields.iter().map(|(l, v)| (l.clone(), v.clone())));
        if self.tabs.active().id != st.tab {
            return;
        }
        let params = BoundParams {
            statements: st.statements,
            values: st.fields.into_iter().collect(),
        };
        let consent = RunConsent {
            params: Some(params),
            part: st.part,
            ..RunConsent::default()
        };
        self.run_active(consent, st.kind);
    }

    /// The [`Modal::RunPart`](crate::ui::modal::Modal::RunPart) chose a
    /// part: runs it, when its tab is still the active one.
    pub(super) fn run_part(&mut self) {
        let Some(super::Modal::RunPart(st)) = self.modal.take() else {
            return;
        };
        if self.tabs.active().id != st.tab {
            return;
        }
        let Some(item) = st.items.into_iter().nth(st.selected) else {
            return;
        };
        let consent = RunConsent {
            part: Some((item.sql, item.offset)),
            ..RunConsent::default()
        };
        self.run_active(consent, st.kind);
    }

    /// Opens a new console, on the connection and the database of the active tab, with the
    /// JavaScript that its `SELECT` becomes, below the SQL in comments: of the statement that
    /// [`App::execute`] would run, or of every one in the selection. It runs nothing. A
    /// statement that is not a `SELECT`, or cannot be translated, opens nothing: the status bar
    /// says why, as when it runs.
    pub(super) fn show_javascript(&mut self) {
        let lang = self.language_of(self.tabs.active().id);
        if lang != Language::MongoShell {
            self.set_status(tr(Msg::JavaScriptMongoOnly), MessageLevel::Info);
            return;
        }
        let tab = self.tabs.active_mut();
        let statements = match statements_to_run(tab, lang, InsideStatement::Largest, None) {
            ToRun::Run(statements) => statements,
            // The largest part is the statement: there is nothing to choose.
            ToRun::Ask(_) => return,
        };
        if statements.is_empty() {
            self.set_status(tr(Msg::NoStatement), MessageLevel::Warning);
            return;
        }
        let mut scripts = Vec::new();
        for (statement, offset) in &statements {
            match sql::read(statement) {
                Ok(Some(select)) => scripts.push(sql::commented_script(statement, &select.js)),
                Ok(None) => {
                    self.set_status(no_generated_javascript(statement), MessageLevel::Info);
                    return;
                }
                Err(e) => {
                    let buf = &self.tabs.active().buffer;
                    let at = error_cursor(buf, statement, Some(*offset), Some(e.at), false);
                    self.set_status(with_place(at, e.message()), MessageLevel::Error);
                    return;
                }
            }
        }
        let tab = self.tabs.active();
        let conn = tab.connection_id.clone();
        let database = tab.database.clone();
        self.tabs.open_console_with(&scripts.join("\n"));
        let new = self.tabs.active_mut();
        new.connection_id = conn;
        new.database = database;
        // It is there to be read, from its start.
        new.buffer.set_cursor(Pos::default());
        self.focus = Focus::Editor;
    }

    /// On a production connection (`cfg`), asks before running the
    /// destructive ones among `statements` (lexed with `dialect`), if any
    /// ([`Modal::ConfirmDestructive`](crate::ui::modal::Modal::ConfirmDestructive));
    /// true when it asks.
    fn ask_destructive(
        &mut self,
        cfg: &ConnectionConfig,
        dialect: Dialect,
        statements: &[String],
    ) -> bool {
        if !cfg.production {
            return false;
        }
        let items = destructive_items(statements, dialect);
        if items.is_empty() {
            return false;
        }
        let tab = self.tabs.active().id;
        self.confirming_run = Some(statements.to_vec());
        self.modal = Some(super::Modal::ConfirmDestructive { tab, items });
        true
    }

    /// Cancels the active tab's run. When rows are already on screen this
    /// means "stop fetching": the rows stay, the result is marked stopped
    /// (still partial) and the run's end only reaches the history (updating
    /// the entry recorded at the first page), and the status when the
    /// statement had written (see [`statement_event`]).
    pub(super) fn cancel_run(&mut self) {
        let tab = self.tabs.active_mut();
        let (Some(s), Some(_)) = (&tab.session, tab.running) else {
            self.set_status(tr(Msg::NothingRunning), MessageLevel::Info);
            return;
        };
        s.send(SessionCommand::Cancel);
        tab.take_question();
        if let Some(run) = tab.pending.as_mut() {
            run.cancel_requested = true;
        }
        let shown = tab
            .results
            .current_mut()
            .map(|t| &mut t.rs)
            .filter(|rs| !rs.columns().is_empty() && rs.row_count() > 0 && rs.can_fetch_more());
        if let Some(rs) = shown {
            rs.stopped = true;
            for e in tab.supersede() {
                self.record(e);
            }
            self.set_status(tr(Msg::RunCancelled), MessageLevel::Warning);
        }
    }

    /// Shows the question of the active tab's script
    /// ([`Modal::ConfirmOp`](crate::ui::modal::Modal::ConfirmOp)) once no
    /// other dialog is open, and closes the dialog of a question that is
    /// gone or is not the active tab's. Runs after every event and before
    /// every draw.
    ///
    /// On a terminal too small to draw it the dialog stays open, so that its
    /// keys never reach the editor, and takes no yes. Its silence starts when
    /// the user can see it: again after that, and after an SSH question that
    /// had put it aside.
    ///
    /// The question of the AI agent's script
    /// ([`Modal::AiConfirm`](crate::ui::modal::Modal::AiConfirm)) follows the
    /// same rules, once its AI tab is focused ([`App::ai_show_confirm`]).
    pub(super) fn sync_op_question(&mut self) {
        use super::Modal::ConfirmOp;
        self.stashed_modal.take_if(|m| m.asks_about_op());
        self.ai_show_confirm();
        let now = self.op_now();
        let seen = !compute(self.area, &self.vis, &self.sizes).too_small;
        let tab = self.tabs.active();
        if let Some(ConfirmOp {
            tab: of, question, ..
        }) = &self.modal
        {
            let asks = tab.question.as_ref().map(|q| q.question);
            if *of != tab.id || asks != Some(*question) {
                self.modal = None;
            }
        }
        if let (Some(q), None) = (&tab.question, &self.modal) {
            self.modal = Some(super::Modal::confirm_op(
                tab.id,
                q.question,
                tab.pending
                    .as_ref()
                    .map(|run| run.connection_name.clone())
                    .unwrap_or_default(),
                q.detail.clone(),
                q.class,
                OpNotes {
                    no_tx: self.lacks_manual_mode(tab),
                    capped: q.capped,
                    production: false,
                    leaves_tx: q.leaves_tx,
                    saves_earlier: q.saves_earlier,
                },
            ));
        }
        if let Some(m) = self.modal.as_mut() {
            m.set_confirm_op_seen(seen, now, self.last_y);
        }
    }

    /// The [`Modal::ConfirmOp`](crate::ui::modal::Modal::ConfirmOp) open was
    /// answered: tells the script, unless that question is gone. So was the
    /// AI agent's.
    pub(super) fn answer_op_question(&mut self, allow: bool) {
        if matches!(self.modal, Some(super::Modal::AiConfirm { .. })) {
            return self.ai_confirm_answered(allow);
        }
        let Some(super::Modal::ConfirmOp { tab, question, .. }) = self.modal.take() else {
            return;
        };
        let Some(tab) = self.tabs.get_mut(tab) else {
            return;
        };
        let asks = tab.question.as_ref().map(|q| q.question);
        let asked = (asks == Some(question))
            .then(|| tab.take_question())
            .flatten();
        if let (Some(q), Some(s)) = (asked, &tab.session) {
            s.send(SessionCommand::ConfirmOpAnswer {
                run_id: q.run_id,
                question: q.question,
                allow,
            });
        }
        if tab.no_tx_unsaid.take() == Some(self.status_count) {
            self.set_status(tr(Msg::MongoStandaloneNoTx), MessageLevel::Warning);
        }
    }

    /// Asks the active tab's worker for the next page, once per full page,
    /// when the result tab shown is the current statement's.
    fn fetch_more(&mut self) {
        let tab = self.tabs.active_mut();
        if !tab.results.active_is_current() || !tab.page_pending() {
            return;
        }
        if let Some(s) = &tab.session {
            s.send(SessionCommand::FetchMore);
            tab.fetching = true;
        }
    }

    /// Sends a history entry that is final as it is to the writer task.
    pub(super) fn record(&mut self, e: NewEntry) {
        self.send_history(HistoryCommand::Append {
            key: None,
            entry: e,
        });
    }

    /// Records a notice about connection `conn_id` as a [`RunStatus::Warning`]
    /// Output entry, through the same path as executions.
    pub(super) fn record_notice(&mut self, conn_id: &str, text: String) {
        self.record_notice_of(conn_id, None, text);
    }

    /// [`App::record_notice`], of the tab with key `tab_key`: shown with the
    /// tab's other entries.
    fn record_notice_of(&mut self, conn_id: &str, tab_key: Option<String>, text: String) {
        let connection_name = self
            .store
            .get(conn_id)
            .map_or_else(|| conn_id.to_string(), |c| c.name.clone());
        self.record(NewEntry {
            at: jiff::Timestamp::now(),
            connection_id: conn_id.to_string(),
            connection_name,
            sql: text,
            kind: StatementKind::Other,
            status: RunStatus::Warning,
            rows: None,
            partial: false,
            duration_ms: 0,
            error: None,
            tab_key,
            stmt_offset: None,
            error_pos: None,
            database: None,
            source: RunSource::User,
        });
    }

    /// [`App::record_notice_of`] tab `id`, about its connection.
    fn record_tab_notice(&mut self, id: u64, text: String) {
        let Some(tab) = self.tabs.get(id) else {
            return;
        };
        if let Some(conn) = tab.connection_id.clone() {
            self.record_notice_of(&conn, Some(tab.key.clone()), text);
        }
    }

    /// Sends a command to the history writer task.
    fn send_history(&mut self, cmd: HistoryCommand) {
        if let Some(tx) = &self.history {
            if tx.send(cmd).is_err() {
                self.history = None;
            }
        }
    }

    /// Closes the workers of the tabs matching `which`, recording the
    /// statements they interrupt and the final outcome of entries recorded
    /// at their first page (the worker reports nothing after `Close`).
    /// Every session close goes through here.
    pub(super) fn close_sessions(&mut self, which: impl Fn(&EditorTab) -> bool) {
        for t in self.tabs.iter().filter(|t| which(t) && t.has_open_tx()) {
            if let (Some(s), Some(conn)) = (&t.session, &t.connection_id) {
                self.closed_in_tx
                    .insert(s.id, (conn.clone(), t.key.clone()));
            }
        }
        let cmds: Vec<HistoryCommand> = self
            .tabs
            .iter_mut()
            .filter(|t| which(t))
            .flat_map(|t| {
                let mut cmds = unreported_updates(t);
                cmds.extend(
                    t.close_session()
                        .into_iter()
                        .map(|entry| HistoryCommand::Append { key: None, entry }),
                );
                cmds
            })
            .collect();
        for c in cmds {
            self.send_history(c);
        }
    }

    /// Result: moves the cursor of the result tab shown (or scrolls its
    /// text).
    pub(super) fn grid_nav(&mut self, n: NavInput) {
        if self.shows_plan() {
            return self.plan_nav(n);
        }
        let area = compute(self.area, &self.vis, &self.sizes)
            .bottom
            .unwrap_or_default();
        let tab = self.tabs.active_mut();
        let h = page_height(area, &tab.results);
        let Some(t) = tab.results.active_mut() else {
            return;
        };
        let outcome = match t.text.as_mut() {
            Some(text) => text.nav(&t.rs, n, h),
            None => t.grid.nav(&t.rs, n, h),
        };
        if outcome == GridOutcome::NeedMore {
            self.fetch_more();
        }
    }

    /// Result: selects every loaded cell of the result tab shown.
    pub(super) fn select_all(&mut self) {
        if let Some(t) = self.tabs.active_mut().results.active_mut() {
            t.grid.select_all(&t.rs);
        }
    }

    /// Result: selects the whole columns of the selection (`Ctrl+Space`).
    pub(super) fn select_column(&mut self) {
        if let Some(t) = self.tabs.active_mut().results.active_mut() {
            let (from, to) = t.grid.selected_columns();
            t.grid.select_columns(&t.rs, from, to);
        }
    }

    /// The grid's visual keys with the vim keymap (`GRID_VIM_HELP`): `v`,
    /// `V` and `Ctrl+v` start, switch or leave a visual mode, `o` goes to
    /// the selection's other corner and `Esc` leaves visual mode. Any other
    /// key, or another panel, does nothing. In the text view the visual
    /// keys only say how to get back to the grid.
    pub(super) fn grid_visual_key(&mut self, k: &KeyEvent) {
        let grid = self.focus == Focus::Bottom && self.vis.bottom == Some(BottomTab::Result);
        if !grid || self.shows_plan() {
            return;
        }
        let edit: fn(&mut GridState) = match (k.code, k.modifiers - KeyModifiers::SHIFT) {
            (KeyCode::Char('v'), KeyModifiers::NONE) => |g| g.toggle_visual(GridVisual::Cells),
            (KeyCode::Char('V'), KeyModifiers::NONE) => |g| g.toggle_visual(GridVisual::Rows),
            (KeyCode::Char('v' | 'V'), KeyModifiers::CONTROL) => {
                |g| g.toggle_visual(GridVisual::Columns)
            }
            (KeyCode::Char('o'), KeyModifiers::NONE) => |g| g.other_corner(),
            (KeyCode::Esc, _) => |g| g.leave_visual(),
            _ => return,
        };
        if self.shows_text() {
            // The visual keys are the grid's, like its other actions;
            // `Esc` has no visual mode to leave there.
            if k.code != KeyCode::Esc {
                self.say_grid_only();
            }
            return;
        }
        let Some(t) = self.tabs.active_mut().results.active_mut() else {
            return;
        };
        if t.rs.columns().is_empty() || t.rs.error.is_some() {
            return;
        }
        edit(&mut t.grid);
    }

    /// Result: shows the previous result tab.
    pub(super) fn prev_result_tab(&mut self) {
        self.tabs.active_mut().results.prev();
    }

    /// Result: shows the next result tab.
    pub(super) fn next_result_tab(&mut self) {
        self.tabs.active_mut().results.next();
    }

    /// Output: cycle the history filter (all / the tab / the tab's connection).
    pub(super) fn output_filter(&mut self) {
        let tab = self.tabs.active();
        let (key, conn) = (tab.key.clone(), tab.connection_id.clone());
        self.output.cycle_filter(Some(&key), conn.as_deref());
    }

    /// Output: "go to error". On an error entry, activates the tab that ran
    /// it and puts the cursor where the error is (see [`error_cursor`]);
    /// says so when the tab was closed or the statement is no longer in it.
    /// Any other entry opens its SQL in a new console
    /// ([`App::output_reopen`]).
    pub(super) fn output_go_to_error(&mut self) {
        let Some(e) = self
            .output
            .visible()
            .get(self.output.selected)
            .map(|e| (*e).clone())
        else {
            return;
        };
        if e.status == RunStatus::Warning {
            return;
        }
        if e.status != RunStatus::Error {
            self.output_reopen();
            return;
        }
        let index = e
            .tab_key
            .as_deref()
            .and_then(|k| self.tabs.iter().position(|t| t.key == k));
        let Some(i) = index else {
            self.set_status(tr(Msg::ErrorTabGone), MessageLevel::Warning);
            return;
        };
        self.tabs.set_active(i);
        let vim = self.keymap == crate::config::settings::Keymap::Vim;
        if vim {
            // Before the insert it was filled in ends.
            let id = self.tabs.active().id;
            self.end_snippet(id);
        }
        let tab = self.tabs.active_mut();
        match error_cursor(&tab.buffer, &e.sql, e.stmt_offset, e.error_pos, true) {
            Some(at) => {
                if vim {
                    // Out of a visual selection or an insert first.
                    tab.vim.reset(&mut self.vim, &mut tab.buffer);
                }
                tab.buffer.set_cursor(at);
                self.focus = super::layout::Focus::Editor;
            }
            None => self.set_status(tr(Msg::ErrorStatementGone), MessageLevel::Warning),
        }
    }

    /// Output: open the selected entry's SQL in a new console, on its
    /// connection when that still exists.
    pub(super) fn output_reopen(&mut self) {
        let Some((sql, conn, status)) = self
            .output
            .visible()
            .get(self.output.selected)
            .map(|e| (e.sql.clone(), e.connection_id.clone(), e.status))
        else {
            return;
        };
        // A warning's text is not SQL.
        if status == RunStatus::Warning {
            return;
        }
        self.tabs.open_console_with(&sql);
        let conn = Some(conn).filter(|c| self.store.get(c).is_some());
        self.tabs.active_mut().connection_id = conn;
        self.focus = super::layout::Focus::Editor;
    }

    /// Output: shows the whole SQL (and error) of the selected entry.
    pub(super) fn output_view_sql(&mut self) {
        let Some(e) = self.output.visible().get(self.output.selected).copied() else {
            return;
        };
        let time = crate::ui::output_panel::time_label(
            e.at,
            jiff::Timestamp::now(),
            &jiff::tz::TimeZone::system(),
        );
        let mut text = e.sql.clone();
        if let Some(err) = &e.error {
            text.push_str("\n\n");
            text.push_str(err);
        }
        let title = format!("{} · {}", e.connection_name, time);
        self.modal = Some(super::Modal::TextView(
            crate::ui::modal::TextViewState::new(title, text),
        ));
    }

    /// Output: copies the SQL of the selected entry.
    pub(super) fn output_copy_sql(&mut self) {
        let Some(sql) = self
            .output
            .visible()
            .get(self.output.selected)
            .map(|e| e.sql.clone())
        else {
            return;
        };
        self.copy_text(sql);
    }

    /// Routes a worker event to the metadata worker, the AI conversation
    /// (its agent session) or the tab that owns it. The answer to a
    /// Commit/Rollback may end the app (a quit that waited for it).
    pub(super) fn on_session(&mut self, id: SessionId, ev: SessionEvent) -> Control {
        let news = TxNews::of(&ev);
        let agreed = self.ai_commit_agreed(id);
        let count = self.status_count;
        // Its tab, when what the event says does not tell which it is about.
        let unnamed = match &ev {
            SessionEvent::TxNotice(Msg::MongoTxExpired | Msg::MongoTxCheckFailed) => {
                let tab = self.tabs.by_session(id).map(|t| t.id);
                tab.or_else(|| self.ai_mongo_tab(id))
            }
            // An agent's on MongoDB may lose its transaction with any of
            // these.
            SessionEvent::TxNotice(_)
            | SessionEvent::TxState { .. }
            | SessionEvent::Failed { .. }
            | SessionEvent::Disconnected { .. }
            | SessionEvent::WorkerDied { .. }
            | SessionEvent::ConnectFailed(_) => self.ai_mongo_tab(id),
            _ => None,
        };
        let control = self.on_session_event(id, ev);
        let said = self.status.clone().filter(|_| self.status_count != count);
        self.tell_asked_txs(id, news, said.as_ref(), agreed);
        if let Some(tab) = unnamed.filter(|_| said.is_some()) {
            self.name_tab_in_status(tab);
        }
        control
    }

    /// Does what [`App::on_session`] says.
    fn on_session_event(&mut self, id: SessionId, ev: SessionEvent) -> Control {
        if let SessionEvent::Connecting {
            stage: ConnectStage::Warnings(warnings),
        } = &ev
        {
            self.tunnel_warnings(id, warnings);
            return Control::Continue;
        }
        let version = match &ev {
            SessionEvent::Connected { version, .. } => Some(version.clone()),
            _ => None,
        };
        if let Some(key) = self.meta_key(id) {
            if let Some(v) = &version {
                self.server_versions.insert(key.conn.clone(), v.clone());
                self.password_verified(&key.conn);
                self.server_warnings(&key.conn, v);
            }
            self.on_meta_event(&key, ev);
            // An open list takes what arrived, or one waiting for it opens.
            self.completion_metadata_arrived();
            return Control::Continue;
        }
        if let Some(conn) = self.ai_session_connection(id) {
            if let Some(v) = &version {
                self.server_versions.insert(conn.clone(), v.clone());
                self.password_verified(&conn);
                self.server_warnings(&conn, v);
            }
            return self.on_ai_session(id, ev);
        }
        let Some(tab) = self.tabs.by_session(id) else {
            // The tab was closed. What was saved is not undone with it.
            if let SessionEvent::TxSavedBy { op, .. } = &ev {
                if let Some((conn, key)) = self.closed_in_tx.get(&id).cloned() {
                    self.record_notice_of(&conn, Some(key), tx_saved_by(op));
                }
            }
            return Control::Continue;
        };
        let tab_id = tab.id;
        if let (Some(v), Some(conn)) = (&version, &tab.connection_id) {
            self.server_versions.insert(conn.clone(), v.clone());
        }
        let mut picked = None;
        match &ev {
            SessionEvent::Connected {
                database,
                manual_tx,
                tx_limit,
                ..
            } => {
                tab.manual_tx = *manual_tx;
                tab.tx_limit = *tx_limit;
                tab.connecting = false;
                tab.session_down = false;
                tab.connecting_via = None;
                tab.connecting_hop = None;
                tab.session_database.clone_from(database);
            }
            // A database picked while connecting (a `UseDatabase` the
            // session never answered) is not lost: the next session opens
            // there.
            SessionEvent::ConnectFailed(_) => picked = tab.use_pending.take(),
            _ => {}
        }
        if let Some(db) = picked {
            tab.database = Some(db.clone());
            if let (Some(path), Some(conn)) = (tab.path.clone(), tab.connection_id.clone()) {
                self.remember_file_connection(&path, &conn, Some(db));
            }
        }
        let Some(tab) = self.tabs.get_mut(tab_id) else {
            return Control::Continue;
        };
        let conn = tab.connection_id.clone();
        if let (Some(v), Some(conn)) = (&version, &conn) {
            self.password_verified(conn);
            self.server_warnings(conn, v);
        }
        if let (SessionEvent::ConnectFailed(e), Some(conn)) = (&ev, &conn) {
            self.drop_unverified_password(conn, e);
        }
        let ev = match ev {
            SessionEvent::DatabaseChanged { database } => {
                self.database_changed(tab_id, database);
                self.completion_tab_moved(tab_id);
                return Control::Continue;
            }
            SessionEvent::Connecting { stage } => {
                let (via, hop) = match stage {
                    ConnectStage::Ssh(hop) => {
                        let alias = conn
                            .as_deref()
                            .and_then(|c| self.store.get(c))
                            .and_then(|c| c.ssh())
                            .map(|ssh| ssh.host.clone());
                        (alias, Some(hop))
                    }
                    ConnectStage::Database | ConnectStage::Warnings(_) => (None, None),
                };
                if let Some(tab) = self.tabs.get_mut(tab_id) {
                    tab.connecting_via = via;
                    tab.connecting_hop = hop;
                }
                return Control::Continue;
            }
            SessionEvent::ConnectFailed(e) if super::connect::needs_password(&e) => {
                if self.password_for_tab(tab_id, &e) {
                    return Control::Continue;
                }
                SessionEvent::ConnectFailed(e)
            }
            ev => ev,
        };
        if let SessionEvent::TxSavedBy { run_id, op } = &ev {
            let text = tx_saved_by(op);
            self.asked_tx_saved(tab_id, &text);
            if let Some(run) = self.tabs.get_mut(tab_id).and_then(|t| t.run_mut(*run_id)) {
                run.tells_tx();
            }
            self.record_tab_notice(tab_id, text);
            return Control::Continue;
        }
        if let SessionEvent::TxNotice(msg @ (Msg::MongoTxExpired | Msg::MongoTxCheckFailed)) = &ev {
            // The bar says it too, until the next key. The statements that
            // wrote in it stay as Ok in the Output.
            self.record_tab_notice(tab_id, tr(*msg).to_owned());
        }
        let done = match &ev {
            SessionEvent::TxDone { op, result } => Some((*op, result.clone())),
            _ => None,
        };
        let ddl = match &ev {
            SessionEvent::Done { summary, .. } => summary.kind == StatementKind::Ddl,
            // Cancelled with nothing undone: what it created or dropped stays.
            SessionEvent::Failed {
                error: DbError::CancelledAfterWrites { kind, .. },
                ..
            } => *kind == StatementKind::Ddl,
            _ => false,
        };
        // A COMMIT or ROLLBACK typed as SQL counts as the command.
        let typed_tx = match &ev {
            SessionEvent::Done { run_id, index, .. } => self.typed_tx_end(tab_id, *run_id, *index),
            _ => None,
        };
        let connected = matches!(&ev, SessionEvent::Connected { .. });
        let down = matches!(
            &ev,
            SessionEvent::ConnectFailed(_)
                | SessionEvent::Disconnected { .. }
                | SessionEvent::WorkerDied { .. }
        );
        let asks = matches!(&ev, SessionEvent::ConfirmOp { .. });
        let mongo = self.language_of(tab_id) == Language::MongoShell;
        let instead = mongo.then(|| self.mongo_tx_status(tab_id, &ev)).flatten();
        let Some(tab) = self.tabs.get_mut(tab_id) else {
            return Control::Continue;
        };
        let was = tab.tx;
        let (cmds, status) = on_tab_event(tab, ev, &mut self.next_entry_key);
        let asks = asks && tab.question.is_some();
        let opened = mongo && was == TxState::Idle && tab.tx == TxState::Open;
        let over = mongo && was == TxState::Open && tab.tx != TxState::Open;
        for c in cmds {
            self.send_history(c);
        }
        if over {
            self.unsay_mongo_tx_opened(tab_id);
        }
        if let Some((msg, level)) = instead.or(status) {
            self.set_status(msg, level);
        }
        if opened {
            self.say_mongo_tx_opened(tab_id);
        }
        if asks {
            // The status bar says that it waits (`App::status_main`), which
            // an older message would hide. That the server has no
            // transactions, the dialog says meanwhile.
            let no_tx = tr(Msg::MongoStandaloneNoTx);
            let hidden = self.status.take().is_some_and(|(m, _)| m.contains(no_tx));
            let count = self.status_count;
            if let Some(tab) = self.tabs.get_mut(tab_id).filter(|_| hidden) {
                tab.no_tx_unsaid = Some(count);
            }
        }
        if connected {
            self.completion_tab_connected(tab_id);
            let lacks = |t: &EditorTab| self.lacks_manual_mode(t);
            if self.tabs.get(tab_id).is_some_and(lacks) {
                self.prepend_status(tr(Msg::MongoStandaloneNoTx).into(), MessageLevel::Warning);
            }
        }
        if mongo && (connected || down) && self.tabs.active().id == tab_id {
            // Whether fields may be sampled changed with the connection.
            self.completion_metadata_arrived();
        }
        if ddl {
            self.after_ddl(tab_id);
            if mongo {
                // Saved already, whatever the mode: a MongoDB session runs
                // no DDL in its transaction.
                self.completion_tx_done(tab_id, TxOp::Commit, true);
            }
        }
        if let Some((op, result)) = &done {
            self.completion_tx_done(tab_id, *op, result.is_ok());
        }
        if let Some(op) = typed_tx {
            self.asked_tx_ends_typed(tab_id);
            self.completion_tx_done(tab_id, op, true);
        }
        match done {
            Some((op, result)) => self.tx_done(tab_id, super::tx::TxTarget::Editor, op, &result),
            None => Control::Continue,
        }
    }

    /// The session of tab `tab_id` is now in `database` (a MySQL `USE`,
    /// typed or sent by the picker): the tab and its file follow.
    fn database_changed(&mut self, tab_id: u64, database: Option<String>) {
        let Some(tab) = self.tabs.get_mut(tab_id) else {
            return;
        };
        tab.session_database.clone_from(&database);
        tab.database = database.clone();
        if let (Some(path), Some(conn)) = (tab.path.clone(), tab.connection_id.clone()) {
            self.remember_file_connection(&path, &conn, database);
        }
    }

    /// Shows the warnings of a tunnel just established (every login's and
    /// `ssh_config`'s), prefixed with its host, for the connection of
    /// session `id`; the tunnel hands them out once.
    fn tunnel_warnings(&mut self, id: SessionId, warnings: &[String]) {
        let conn = match self.meta_key(id) {
            Some(key) => Some(key.conn),
            None => self
                .tabs
                .by_session(id)
                .and_then(|t| t.connection_id.clone())
                .or_else(|| self.ai_session_connection(id)),
        };
        let host = conn
            .as_deref()
            .and_then(|c| self.store.get(c))
            .and_then(|c| c.ssh())
            .map(|ssh| ssh.host.clone())
            .unwrap_or_default();
        let lines: Vec<String> = warnings
            .iter()
            .map(|w| format!("ssh {host}: {w}"))
            .collect();
        if let Some(conn) = &conn {
            for line in &lines {
                self.record_notice(conn, line.clone());
            }
        }
        let text = lines.join(" · ");
        self.append_status(text, MessageLevel::Warning);
    }

    /// Warns, once per connection per process, that the server reached by
    /// connection `conn_id` is older than supported or is not the product
    /// the connection is marked as.
    fn server_warnings(&mut self, conn_id: &str, version: &ServerVersion) {
        let Some(cfg) = self.store.get(conn_id) else {
            return;
        };
        let mut warnings = Vec::new();
        if version.below_minimum() && self.version_warned.insert(conn_id.to_string()) {
            warnings.push(trf(
                Msg::ServerTooOld,
                &[
                    ("product", &version.product.name()),
                    ("version", &version.version),
                    ("min", &minimum_version(version.product)),
                ],
            ));
        }
        if version.differs_from(cfg.kind) && self.kind_warned.insert(conn_id.to_string()) {
            warnings.push(trf(
                Msg::KindMismatch,
                &[
                    ("chosen", &cfg.kind.product().name()),
                    ("server", &version.product.name()),
                ],
            ));
        }
        if !warnings.is_empty() {
            for w in &warnings {
                self.record_notice(conn_id, w.clone());
            }
            self.set_status(warnings.join(" · "), MessageLevel::Warning);
        }
    }
}

/// What the Output says when operation `op` committed the open transaction.
fn tx_saved_by(op: &str) -> String {
    trf(Msg::MongoTxSavedBy, &[("op", &op)])
}

/// The oldest supported version of `product` ([`Product::minimum`], the
/// one `ServerVersion::below_minimum` checks against), as the warning
/// shows it: `13` (PostgreSQL numbers its majors alone), `8.0`, `10.6`;
/// a patch level only when it is not 0.
fn minimum_version(product: Product) -> String {
    let Some((major, minor, patch)) = product.minimum() else {
        return String::new();
    };
    match (product, minor, patch) {
        (_, _, p) if p != 0 => format!("{major}.{minor}.{p}"),
        (Product::Postgres, 0, _) => major.to_string(),
        _ => format!("{major}.{minor}"),
    }
}

impl App {
    /// The worker of tab `tab_id` could not connect for want of a (valid)
    /// password: opens the password dialog, which runs the tab again once a
    /// password is typed. The run that asked is not recorded (it never
    /// started and will run again); the tab forgets its stopped worker.
    /// Returns false when the dialog could not open (another one is open).
    fn password_for_tab(&mut self, tab_id: u64, e: &DbError) -> bool {
        let conn = self.tabs.get(tab_id).and_then(|t| t.connection_id.clone());
        let Some(cfg) = conn.and_then(|c| self.store.get(&c).cloned()) else {
            return false;
        };
        // The run is redone as it was sent: a query or an EXPLAIN.
        let kind = self
            .tabs
            .get(tab_id)
            .and_then(|t| t.pending.as_ref())
            .map_or(RunKind::Query, |run| run.kind);
        if !self.ask_password(
            &cfg.id,
            &cfg.name,
            e,
            PendingConnect::Execute { tab: tab_id, kind },
        ) {
            return false;
        }
        let Some(tab) = self.tabs.get_mut(tab_id) else {
            return true;
        };
        tab.pending = None;
        // The session is redone with the password: a mode chosen for it
        // still holds.
        let chosen = tab.chosen_mode.take();
        // Superseded runs that never started are recorded as interrupted.
        let entries = tab.close_session();
        tab.chosen_mode = chosen;
        tab.results.clear();
        for e in entries {
            self.record(e);
        }
        true
    }
}

type Status = Option<(String, MessageLevel)>;

/// The update of an entry stopped with `rows` loaded: still `ok`, partial.
fn stopped_update(key: u64, rows: u64) -> HistoryCommand {
    HistoryCommand::Update {
        key,
        update: EntryUpdate {
            kind: None,
            status: RunStatus::Ok,
            rows: Some(rows),
            partial: true,
            error: None,
        },
    }
}

/// When the tab's current statement holds a full page waiting for
/// `FetchMore` and its entry was recorded at the first page, takes that
/// entry's key and returns its update with the rows loaded so far. Used
/// before a new run supersedes it: the worker discards a query's pending
/// page quietly, so no `Done`/`Failed` will ever update the entry. The others
/// report their end, which updates it: a run still fetching, a write that
/// returns rows and a MongoDB statement, which may have written.
fn pending_page_update(tab: &mut EditorTab) -> Option<HistoryCommand> {
    if !tab.page_pending() {
        return None;
    }
    let run = tab.pending.as_mut()?;
    let index = run.current?;
    if run.lang == Language::MongoShell || run.kind(index) != StatementKind::Select {
        return None;
    }
    let key = run.take_entry_key(index)?;
    Some(stopped_update(key, run.rows_seen))
}

/// Updates for every entry of the tab's runs (current or superseded) that
/// was recorded at its first page and still awaits its outcome, with the
/// rows loaded so far. Used before closing the session, after which the
/// worker reports nothing.
fn unreported_updates(tab: &mut EditorTab) -> Vec<HistoryCommand> {
    tab.pending
        .iter_mut()
        .chain(tab.stale.iter_mut())
        .filter_map(|run| {
            let key = run.take_entry_key(run.current?)?;
            Some(stopped_update(key, run.rows_seen))
        })
        .collect()
}

/// Applies a worker event to its tab; returns the history commands to send
/// and a status message to show. `next_key` numbers the history entries
/// that will be updated later.
fn on_tab_event(
    tab: &mut EditorTab,
    ev: SessionEvent,
    next_key: &mut u64,
) -> (Vec<HistoryCommand>, Status) {
    match ev {
        SessionEvent::ConnectFailed(e) => {
            let (entries, status) = connect_failed(tab, &e);
            let cmds = entries
                .into_iter()
                .map(|entry| HistoryCommand::Append { key: None, entry })
                .collect();
            (cmds, status)
        }
        // The worker stopped: the next execution starts a new session.
        // A cancel that timed out says so itself (`CancelTimeout`).
        SessionEvent::Disconnected { error, tx_lost } => {
            let mut msg = error.localized();
            if tx_lost {
                msg = format!("{msg} · {}", tr(Msg::TxLost));
            }
            session_ended(tab, msg)
        }
        SessionEvent::WorkerDied { message } => {
            session_ended(tab, trf(Msg::WorkerDied, &[("message", &message)]))
        }
        ev => session_event(tab, ev, next_key),
    }
}

/// Applies a session-state event (transactions, cancellation) to its tab,
/// or a statement event (see [`statement_event`]).
fn session_event(
    tab: &mut EditorTab,
    ev: SessionEvent,
    next_key: &mut u64,
) -> (Vec<HistoryCommand>, Status) {
    let status = match ev {
        SessionEvent::TxState { state, mode } => {
            tab.tx = state;
            tab.tx_mode = mode;
            None
        }
        SessionEvent::TxDone { op, result } => {
            tab.draining = None;
            match (op, result) {
                (_, Err(e)) => Some((e.localized(), MessageLevel::Error)),
                (TxOp::Commit, Ok(())) => Some((tr(Msg::TxCommitted).into(), MessageLevel::Info)),
                (TxOp::Rollback, Ok(())) => {
                    Some((tr(Msg::TxRolledBack).into(), MessageLevel::Info))
                }
                (TxOp::SetMode | TxOp::UseDatabase, Ok(())) => None,
            }
        }
        SessionEvent::TxNotice(msg) => Some((tr(msg).to_string(), MessageLevel::Warning)),
        // `F9` now asks before a cancel that would abort the transaction.
        // A run the tab no longer follows has nothing left to cancel.
        SessionEvent::Draining { run_id } => {
            let known = tab.running == Some(run_id) || tab.stale.iter().any(|r| r.run_id == run_id);
            known.then(|| {
                tab.draining = Some(run_id);
                (tr(Msg::Draining).to_string(), MessageLevel::Info)
            })
        }
        SessionEvent::CancelFailed { error } => Some((error.localized(), MessageLevel::Warning)),
        // Nobody is asked for a run that was replaced: the worker has been
        // told and withdraws the question by itself.
        SessionEvent::ConfirmOp { run_id, .. } if tab.running != Some(run_id) => None,
        SessionEvent::ConfirmOp {
            run_id,
            question,
            op,
            class,
            detail,
            leaves_tx,
            saves_earlier,
            capped,
        } => {
            let stopping = tab.pending.as_ref().is_some_and(|r| r.cancel_requested);
            if !stopping {
                if let Some(run) = tab.pending.as_mut() {
                    run.asks();
                }
                tab.question = Some(TabQuestion {
                    run_id,
                    question,
                    op,
                    class,
                    detail,
                    capped,
                    leaves_tx,
                    saves_earlier,
                });
            } else if let Some(s) = &tab.session {
                // `F9` came first: never a question, and a script the cancel
                // missed must not wait for an answer.
                s.send(SessionCommand::ConfirmOpAnswer {
                    run_id,
                    question,
                    allow: false,
                });
            }
            None
        }
        ev => return statement_event(tab, ev, next_key),
    };
    (Vec::new(), status)
}

/// The worker stopped after the connection was lost or it panicked
/// (`msg` says which): the statement in flight is recorded as failed with
/// `msg` (and shown so, when it is the current run's), entries recorded at
/// their first page keep the rows loaded, and the tab forgets the session.
fn session_ended(tab: &mut EditorTab, msg: String) -> (Vec<HistoryCommand>, Status) {
    let mut cmds = unreported_updates(tab);
    if let (Some(run), true) = (tab.pending.as_ref(), tab.running.is_some()) {
        let shown = run.current.and_then(|i| {
            let st = run.statements.get(i)?;
            (st.started.is_some() && !st.recorded).then(|| (i, st.sql.clone(), run.elapsed(i)))
        });
        if let Some((i, sql, elapsed)) = shown {
            tab.results.fail(i, &sql, msg.clone(), Some(elapsed));
        }
    }
    let lost: Vec<NewEntry> = tab
        .pending
        .iter_mut()
        .chain(tab.stale.iter_mut())
        .filter_map(|run| run.lost(&msg))
        .collect();
    cmds.extend(
        lost.into_iter()
            .map(|entry| HistoryCommand::Append { key: None, entry }),
    );
    // The worker is gone: nothing to close.
    tab.forget_session_state();
    tab.session_down = true;
    (cmds, Some((msg, MessageLevel::Error)))
}

/// The worker could not connect and has stopped: every run sent to it fails
/// with the connection error, recorded on its first statement (the others
/// never started). The next execution reconnects. A connection given up
/// with `F9` (`Cancelled`) is no error: the runs are recorded as cancelled.
fn connect_failed(tab: &mut EditorTab, e: &DbError) -> (Vec<NewEntry>, Status) {
    let aborted = *e == DbError::Cancelled;
    let msg = if aborted {
        tr(Msg::ConnectAborted).to_string()
    } else {
        e.localized()
    };
    let sql = tab
        .pending
        .as_ref()
        .and_then(|run| run.statements.first())
        .map(|st| st.sql.clone())
        .unwrap_or_default();
    let runs = tab.pending.take().into_iter().chain(tab.stale.drain(..));
    let entries = runs
        .filter_map(|mut run| {
            let o = Outcome {
                kind: run.kind(0),
                status: if aborted {
                    RunStatus::Cancelled
                } else {
                    RunStatus::Error
                },
                rows: None,
                partial: false,
                elapsed: Duration::ZERO,
                error: (!aborted).then(|| msg.clone()),
            };
            run.record(0, o)
        })
        .collect();
    tab.session = None;
    tab.connecting = false;
    tab.session_down = true;
    tab.connecting_via = None;
    tab.connecting_hop = None;
    tab.use_pending = None;
    tab.running = None;
    tab.fetching = false;
    tab.question = None;
    tab.results.clear();
    if aborted {
        return (entries, Some((msg, MessageLevel::Warning)));
    }
    tab.results.fail(0, &sql, msg.clone(), None);
    (entries, Some((msg, MessageLevel::Error)))
}

/// The superseded runs of the tab older than `run_id` that never started:
/// the worker, now starting (or failing) `run_id`, will never run them (it
/// keeps only the latest run sent while it connects or stops a statement).
/// Each is recorded as cancelled, on its first statement, and forgotten.
fn replaced_runs(tab: &mut EditorTab, run_id: u64) -> Vec<NewEntry> {
    let (replaced, kept) = std::mem::take(&mut tab.stale)
        .into_iter()
        .partition(|r| r.run_id < run_id && r.current.is_none());
    tab.stale = kept;
    replaced
        .into_iter()
        .filter_map(|mut run: PendingRun| {
            let o = Outcome {
                kind: run.kind(0),
                status: RunStatus::Cancelled,
                rows: None,
                partial: false,
                elapsed: Duration::ZERO,
                error: None,
            };
            run.record(0, o)
        })
        .collect()
}

/// Applies a statement event (anything but `ConnectFailed`) to its tab.
///
/// History (R13): a statement whose first page fills up while more rows
/// remain is appended right away, partial, under a fresh key from
/// `next_key`; its `Done`/`Failed` then updates that entry with the final
/// outcome, its kind included: a MongoDB script only says at its end that it
/// wrote. Any other statement is appended once, when it ends.
///
/// The end of a superseded run (stopped with `F9`, or replaced by a new run)
/// changes nothing on screen, except the status when the statement wrote:
/// what it wrote stays, whatever the user was told when it was stopped. When
/// a newer run took its place, the text says it is about the previous one.
fn statement_event(
    tab: &mut EditorTab,
    ev: SessionEvent,
    next_key: &mut u64,
) -> (Vec<HistoryCommand>, Status) {
    let current = |tab: &EditorTab, run_id: u64| tab.running == Some(run_id);
    if let SessionEvent::Done { run_id, .. } | SessionEvent::Failed { run_id, .. } = &ev {
        // A statement takes its question with it.
        tab.question.take_if(|q| q.run_id == *run_id);
    }
    match ev {
        // Handled by `on_tab_event` and `session_event` (and
        // `DatabaseChanged` by the app, which also updates the file's
        // binding).
        // The app shows the stage (`App::on_session`).
        SessionEvent::Connecting { .. }
        | SessionEvent::Connected { .. }
        | SessionEvent::Metadata { .. }
        | SessionEvent::ConnectFailed(_)
        | SessionEvent::Disconnected { .. }
        | SessionEvent::WorkerDied { .. }
        | SessionEvent::TxState { .. }
        | SessionEvent::TxDone { .. }
        | SessionEvent::TxNotice(_)
        | SessionEvent::TxSavedBy { .. }
        | SessionEvent::Writes { .. }
        | SessionEvent::Draining { .. }
        | SessionEvent::CancelFailed { .. }
        | SessionEvent::ConfirmOp { .. }
        | SessionEvent::DatabaseChanged { .. } => (Vec::new(), None),
        SessionEvent::Plan {
            run_id,
            index,
            plan,
        } => {
            if current(tab, run_id) {
                super::plan::show_plan(tab, index, *plan);
            }
            (Vec::new(), None)
        }
        SessionEvent::Started { run_id, index, sql } => {
            // The worker drains one statement at a time: any drain is over.
            if tab.draining.is_some_and(|d| d != run_id) {
                tab.draining = None;
            }
            let replaced = replaced_runs(tab, run_id);
            tab.set_run_mark(run_id, index, RunMark::Running);
            let mut conn = None;
            if let Some(run) = tab.run_mut(run_id) {
                conn = Some(run.connection_id.clone());
                run.current = Some(index);
                run.rows_seen = 0;
                run.rows_complete = false;
                run.wrote = None;
                if let Some(st) = run.statements.get_mut(index) {
                    st.at = Some(Timestamp::now());
                    st.started = Some(Instant::now());
                    st.waited = Duration::ZERO;
                    st.asked = None;
                }
            }
            if current(tab, run_id) {
                let database = tab.database.clone();
                tab.results.start(index, sql);
                if let Some(t) = tab.results.current_mut() {
                    t.connection_id = conn;
                    t.database = database;
                }
                tab.fetching = false;
            }
            let cmds = replaced
                .into_iter()
                .map(|entry| HistoryCommand::Append { key: None, entry })
                .collect();
            (cmds, None)
        }
        SessionEvent::Columns { run_id, columns } => {
            if current(tab, run_id) {
                if let Some(t) = tab.results.current_mut() {
                    // Text printed before the columns stays.
                    t.rs.replace_keeping_log(ResultSet::new(columns));
                    t.grid = Default::default();
                    t.aggregates = Default::default();
                }
            }
            (Vec::new(), None)
        }
        SessionEvent::Log { run_id, text } => {
            if current(tab, run_id) {
                if let Some(t) = tab.results.current_mut() {
                    t.rs.push_log(text);
                }
            }
            (Vec::new(), None)
        }
        SessionEvent::Wrote { run_id, kind } => {
            if let Some(run) = tab.run_mut(run_id) {
                run.wrote = Some(kind);
            }
            (Vec::new(), None)
        }
        SessionEvent::MoreColumns { run_id, columns } => {
            // The cursor, the selection and the scroll stay: the new
            // columns go after the existing ones.
            if current(tab, run_id) {
                if let Some(t) = tab.results.current_mut() {
                    t.rs.extend_columns(columns);
                }
            }
            (Vec::new(), None)
        }
        SessionEvent::Rows {
            run_id,
            rows,
            complete,
        } => {
            // A query is recorded when its first page is shown (R13): the
            // loaded count, marked partial, updated when the statement ends.
            // Counted for superseded runs too, whose quietly discarded page
            // would otherwise never be recorded.
            let n = rows.len() as u64;
            let first_page = tab.run_mut(run_id).and_then(|run| {
                run.rows_seen += n;
                run.rows_complete |= complete;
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
                let entry = run.record(i, o)?;
                *next_key += 1;
                let key = *next_key;
                if let Some(st) = run.statements.get_mut(i) {
                    st.entry_key = Some(key);
                }
                Some(HistoryCommand::Append {
                    key: Some(key),
                    entry,
                })
            });
            if current(tab, run_id) {
                if let Some(t) = tab.results.current_mut() {
                    t.rs.push_rows(rows, complete);
                    // A page is over when it is full or the result ended.
                    if t.rs.complete || t.rs.row_count() % PAGE_SIZE == 0 {
                        tab.fetching = false;
                    }
                }
            }
            (first_page.into_iter().collect(), None)
        }
        SessionEvent::Done {
            run_id,
            index,
            summary,
            elapsed,
            rows_fetched,
        } => {
            let status = if !current(tab, run_id) {
                // It had its effects before the run was stopped or replaced.
                let effects =
                    !matches!(summary.kind, StatementKind::Select | StatementKind::Explain);
                effects.then(|| {
                    let text = outcome_text(summary.kind, summary.rows_affected, false);
                    trf(Msg::StoppedRunDone, &[("summary", &text)])
                })
            } else {
                // A MySQL `CALL` may return results the grid does not show.
                let n = summary.extra_results;
                (n > 0).then(|| trf(Msg::ExtraResultsDropped, &[("n", &n)]))
            };
            let status = status.map(|msg| (msg, MessageLevel::Warning));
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
            let e = tab
                .run_mut(run_id)
                .and_then(|run| match run.take_entry_key(index) {
                    // Recorded at its first page: the final count. Rows that
                    // never all arrived (stopped, or cut short because later
                    // statements followed) leave the result partial.
                    // The count of a write is whole all the same.
                    Some(key) => Some(HistoryCommand::Update {
                        key,
                        update: EntryUpdate {
                            kind: Some(summary.kind),
                            status: RunStatus::Ok,
                            rows,
                            partial: summary.kind == StatementKind::Select && !run.rows_complete,
                            error: None,
                        },
                    }),
                    None => run
                        .record(index, o)
                        .map(|entry| HistoryCommand::Append { key: None, entry }),
                });
            if current(tab, run_id) {
                let is_last = tab
                    .pending
                    .as_ref()
                    .is_none_or(|run| index + 1 >= run.statements.len());
                let mut without_rows = false;
                // A plan stays: it is the statement's result.
                let planned = tab.results.current().is_some_and(|t| t.plan.is_some());
                if let Some(rs) = tab.results.current_mut().map(|t| &mut t.rs) {
                    rs.summary = Some(summary);
                    rs.elapsed = Some(elapsed);
                    // Nothing more will come for this statement. A query
                    // whose rows did not all arrive (cut short because later
                    // statements followed) stays partial.
                    without_rows = rs.columns().is_empty();
                    if without_rows || rs.complete {
                        rs.complete = true;
                    } else {
                        rs.stopped = true;
                    }
                }
                if without_rows && !planned {
                    tab.results.finish_without_rows(index, is_last);
                    // What it printed is all there is to see: show it as
                    // text. Only MongoDB prints, so its rows would be
                    // documents.
                    if let Some(t) = tab.results.current_mut().filter(|t| {
                        t.index == index && t.rs.columns().is_empty() && !t.rs.log.is_empty()
                    }) {
                        t.text = Some(TextView::new(TextFlavor::Documents));
                    }
                }
            }
            tab.set_run_mark(run_id, index, RunMark::Ok);
            let mut cmds: Vec<HistoryCommand> = e.into_iter().collect();
            cmds.extend(
                finish_statement(tab, run_id, index, false)
                    .into_iter()
                    .map(|entry| HistoryCommand::Append { key: None, entry }),
            );
            (cmds, status)
        }
        SessionEvent::Failed {
            run_id,
            index,
            error,
            elapsed,
        } => {
            // A run the worker dropped before it started (`F9` behind a
            // drain) reports this alone: older runs never start either.
            let replaced = replaced_runs(tab, run_id);
            let cancelled = error.is_cancelled();
            let mark = if cancelled {
                RunMark::Cancelled
            } else {
                RunMark::Error
            };
            tab.set_run_mark(run_id, index, mark);
            let position = match &error {
                DbError::Query { position, .. } => *position,
                _ => None,
            };
            // What a cancelled statement had written, which stays.
            let wrote = match &error {
                DbError::CancelledAfterWrites {
                    kind,
                    affected,
                    in_flight,
                    ..
                } => Some((*kind, *affected, *in_flight)),
                _ => None,
            };
            let msg = error.localized();
            let e = tab.run_mut(run_id).and_then(|run| {
                // What stays of a statement that did not end well, or may.
                let left = wrote.map(|(kind, ..)| kind).or(run.wrote);
                let stored = match left {
                    Some(_) => Some(may_have_stayed(&msg)),
                    None => (!cancelled).then(|| msg.clone()),
                };
                if let Some(key) = run.take_entry_key(index) {
                    // Recorded at its first page. Stopping a paged query
                    // keeps it `ok`, with the rows loaded and a `+`.
                    if let Some((kind, rows, in_flight)) = wrote {
                        // Its rows were being shown, so it had ended well but
                        // for them, unless a write is still unanswered.
                        let (status, error) = if in_flight {
                            (RunStatus::Cancelled, stored)
                        } else {
                            (RunStatus::Ok, None)
                        };
                        let update = EntryUpdate {
                            kind: Some(kind),
                            status,
                            rows,
                            partial: false,
                            error,
                        };
                        return Some(HistoryCommand::Update { key, update });
                    }
                    if cancelled {
                        return Some(stopped_update(key, run.rows_seen));
                    }
                    let update = EntryUpdate {
                        kind: left,
                        status: RunStatus::Error,
                        rows: None,
                        partial: false,
                        error: stored,
                    };
                    return Some(HistoryCommand::Update { key, update });
                }
                let o = Outcome {
                    kind: left.unwrap_or_else(|| run.kind(index)),
                    status: if cancelled {
                        RunStatus::Cancelled
                    } else {
                        RunStatus::Error
                    },
                    rows: None,
                    partial: false,
                    elapsed,
                    error: stored,
                };
                run.record(index, o).map(|mut entry| {
                    entry.error_pos = position;
                    HistoryCommand::Append { key: None, entry }
                })
            });
            let mut status = None;
            if current(tab, run_id) {
                let sql = tab
                    .pending
                    .as_ref()
                    .and_then(|run| run.statements.get(index))
                    .map(|st| st.sql.clone())
                    .unwrap_or_default();
                tab.results.fail(index, &sql, msg.clone(), Some(elapsed));
                // What it printed, and what it wrote that stays, is shown as
                // text, which ends with the error (as for `Done`, only
                // MongoDB prints). So is an error that says what stays by
                // itself: it is longer than a row, and text moves sideways.
                let shown = tab.results.current_mut();
                if let Some(t) = shown.filter(|t| wrote.is_some() || !t.rs.log.is_empty()) {
                    t.text = Some(TextView::at_end(TextFlavor::Documents));
                }
                status = Some(if cancelled {
                    (msg, MessageLevel::Warning)
                } else {
                    (
                        failure_status(tab, index, position, msg),
                        MessageLevel::Error,
                    )
                });
            } else if wrote.is_some() {
                // A newer run is what the tab shows: the text must not read
                // as its outcome.
                let msg = if tab.last_run > run_id {
                    trf(Msg::ReplacedRunCancelled, &[("msg", &msg)])
                } else {
                    msg
                };
                status = Some((msg, MessageLevel::Warning));
            }
            // A failure always ends the run: nothing is superseded.
            let _ = finish_statement(tab, run_id, index, true);
            let cmds = replaced
                .into_iter()
                .map(|entry| HistoryCommand::Append { key: None, entry })
                .chain(e)
                .collect();
            (cmds, status)
        }
    }
}

/// The status bar's message for statement `index` of the tab's current run
/// failing with `msg`: with the line and column (1-based, the column in
/// chars) of `position` (a byte offset in the statement) in the editor,
/// when the database gave one and the statement is found there. While the
/// buffer is unchanged since the run, only the statement's own offset
/// counts; after an edit, the statement is searched for.
fn failure_status(tab: &EditorTab, index: usize, position: Option<usize>, msg: String) -> String {
    let at = position.and_then(|p| {
        let run = tab.pending.as_ref()?;
        let st = run.statements.get(index)?;
        let edited = tab.buffer.version() != run.buffer_version;
        // With parameters filled in, the editor holds the text as written.
        let (sql, p) = match &st.origin {
            Some(o) => (o.sql.as_str(), o.position(p)),
            None => (st.sql.as_str(), p),
        };
        error_cursor(&tab.buffer, sql, Some(st.offset), Some(p), edited)
    });
    with_place(at, msg)
}

/// `msg` with the line and column (1-based, the column in chars) of the error, when it is known.
fn with_place(at: Option<Pos>, msg: String) -> String {
    match at {
        Some(at) => trf(
            Msg::ErrorAt,
            &[
                ("line", &(at.line + 1)),
                ("col", &(at.col + 1)),
                ("msg", &msg),
            ],
        ),
        None => msg,
    }
}

/// Forgets a run once its last statement (or a failing one) has reported.
///
/// A run the user cancelled also ends after any statement's `Done` (a write
/// that completed before the interrupt took effect is the worker's last
/// event for it). It moves to the superseded runs rather than being
/// forgotten, in case the worker had already started the next statement
/// before seeing the cancel: that one still reports and is recorded. Returns
/// the history entries of a superseded run evicted to make room.
fn finish_statement(tab: &mut EditorTab, run_id: u64, index: usize, failed: bool) -> Vec<NewEntry> {
    let last = |run: &PendingRun| failed || index + 1 >= run.statements.len();
    // A drain lasts until its statement ends.
    if tab.draining == Some(run_id) {
        tab.draining = None;
    }
    if tab.running == Some(run_id) {
        if tab.pending.as_ref().is_none_or(last) {
            tab.running = None;
            tab.pending = None;
            tab.fetching = false;
        } else if tab.pending.as_ref().is_some_and(|run| run.cancel_requested) {
            return tab.supersede();
        }
    } else if let Some(i) = tab.stale.iter().position(|r| r.run_id == run_id) {
        if last(&tab.stale[i]) {
            tab.stale.remove(i);
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::history::HistoryCommand;
    use crate::app::tabs::Tabs;
    use crate::db::types::{Column, TxMode, TxState, Value};

    #[test]
    fn destructive_items_use_the_dialect() {
        let statements = [
            "select 1".to_string(),
            "delete from t # where id = 1".to_string(),
            "-- old\ndrop\n  table   t".to_string(),
        ];
        // `#` starts a comment only in MySQL.
        assert_eq!(
            destructive_items(&statements, Dialect::Mysql),
            [
                (
                    "delete from t # where id = 1".to_string(),
                    DestructiveReason::DeleteWithoutWhere
                ),
                ("drop table t".to_string(), DestructiveReason::Drop),
            ]
        );
        assert_eq!(
            destructive_items(&statements, Dialect::Postgres),
            [("drop table t".to_string(), DestructiveReason::Drop)]
        );
    }

    /// The statements `statements_to_run` runs, when it does not ask.
    fn run_of(tab: &mut EditorTab, mode: InsideStatement) -> Vec<(String, usize)> {
        match statements_to_run(tab, Language::Sql(Dialect::Sqlite), mode, None) {
            ToRun::Run(v) => v,
            ToRun::Ask(items) => panic!("asks: {items:?}"),
        }
    }

    #[test]
    fn selection_offsets() {
        use crate::editor::Pos;
        let mut tabs = Tabs::new();
        tabs.open_console_with("select 1; select 2;");
        let tab = tabs.active_mut();
        // `select 2`, selected in the middle of the text.
        tab.buffer.set_cursor(Pos { line: 0, col: 10 });
        tab.buffer.extend_selection_to(Pos { line: 0, col: 18 });
        assert_eq!(
            run_of(tab, InsideStatement::Ask),
            [("select 2".to_string(), 10)]
        );
        tab.buffer.select_all();
        assert_eq!(
            run_of(tab, InsideStatement::Ask),
            [("select 1".to_string(), 0), ("select 2".to_string(), 10)]
        );
        // Under the cursor: the statement's own offset.
        tab.buffer.set_cursor(Pos { line: 0, col: 12 });
        assert_eq!(
            run_of(tab, InsideStatement::Ask),
            [("select 2".to_string(), 10)]
        );
    }

    #[test]
    fn parts_by_mode() {
        use crate::editor::Pos;
        let stmt = "select * from (select 1) x";
        let mut tabs = Tabs::new();
        tabs.open_console_with(&format!("select 0;\n{stmt}"));
        let tab = tabs.active_mut();
        // On the `1`, 10 bytes into the text plus 22 into the statement.
        tab.buffer.set_cursor(Pos { line: 1, col: 22 });
        match statements_to_run(
            tab,
            Language::Sql(Dialect::Sqlite),
            InsideStatement::Ask,
            None,
        ) {
            ToRun::Ask(items) => {
                let got: Vec<_> = items.iter().map(|i| (i.sql.as_str(), i.offset)).collect();
                assert_eq!(got, [("select 1", 25), (stmt, 10)]);
            }
            ToRun::Run(v) => panic!("runs {v:?}"),
        }
        assert_eq!(
            run_of(tab, InsideStatement::Smallest),
            [("select 1".to_string(), 25)]
        );
        assert_eq!(
            run_of(tab, InsideStatement::Largest),
            [(stmt.to_string(), 10)]
        );
        // A part chosen earlier runs while the text still holds it.
        let part = ("select 1".to_string(), 25);
        assert!(matches!(
            statements_to_run(
                tab,
                Language::Sql(Dialect::Sqlite),
                InsideStatement::Ask,
                Some(&part)
            ),
            ToRun::Run(v) if v == [part.clone()]
        ));
        // Not once it changed: the run starts over.
        let stale = ("select 2".to_string(), 25);
        assert!(matches!(
            statements_to_run(
                tab,
                Language::Sql(Dialect::Sqlite),
                InsideStatement::Ask,
                Some(&stale)
            ),
            ToRun::Ask(_)
        ));
    }

    #[test]
    fn error_cursor_maps_chars_to_bytes() {
        use crate::editor::{Buffer, Pos};
        let buf = Buffer::from_text("-- c\nselect 'ação' frm x;");
        let sql = "select 'ação' frm x";
        let pos = sql.find("frm").unwrap();
        assert_eq!(pos, 16, "bytes, not chars");
        let at = error_cursor(&buf, sql, Some(5), Some(pos), false);
        assert_eq!(at, Some(Pos { line: 1, col: 14 }));
        // Without a position: the start of the statement.
        let at = error_cursor(&buf, sql, Some(5), None, false);
        assert_eq!(at, Some(Pos { line: 1, col: 0 }));
        // The statement moved: found by searching, unless forbidden.
        let buf = Buffer::from_text("\n\n-- c\nselect 'ação' frm x;");
        assert_eq!(error_cursor(&buf, sql, Some(5), Some(pos), false), None);
        let at = error_cursor(&buf, sql, Some(5), Some(pos), true);
        assert_eq!(at, Some(Pos { line: 3, col: 14 }));
        // No offset recorded (an old entry): searched too.
        let at = error_cursor(&buf, sql, None, Some(pos), true);
        assert_eq!(at, Some(Pos { line: 3, col: 14 }));
        // Gone.
        let buf = Buffer::from_text("select 1");
        assert_eq!(error_cursor(&buf, sql, Some(5), Some(pos), true), None);
    }

    #[test]
    fn failure_status_has_line_and_column() {
        crate::i18n::init(crate::i18n::Locale::PtBr);
        let mut tabs = Tabs::new();
        tabs.open_console_with("select 1;\nselect 'ação', nope;");
        let tab = tabs.active_mut();
        let sql = "select 'ação', nope";
        let mut r = PendingRun::new(
            1,
            "t1".into(),
            "c".into(),
            "conn".into(),
            Language::Sql(Dialect::Sqlite),
            &[("select 1".to_string(), 0), (sql.to_string(), 10)],
        );
        r.buffer_version = tab.buffer.version();
        r.database = Some("main".into());
        tab.pending = Some(r);
        tab.running = Some(1);
        let cursor = tab.buffer.cursor();
        let mut k = 0;
        let started = SessionEvent::Started {
            run_id: 1,
            index: 1,
            sql: sql.into(),
        };
        statement_event(tab, started, &mut k);
        let error = DbError::Query {
            message: "no such column: nope".into(),
            position: Some(sql.find("nope").unwrap()),
        };
        let ev = SessionEvent::Failed {
            run_id: 1,
            index: 1,
            error,
            elapsed: Duration::ZERO,
        };
        let (cmds, status) = statement_event(tab, ev, &mut k);
        let want = trf(
            Msg::ErrorAt,
            &[("line", &2), ("col", &16), ("msg", &"no such column: nope")],
        );
        assert_eq!(status, Some((want, MessageLevel::Error)));
        match cmds.as_slice() {
            [HistoryCommand::Append { key: None, entry }] => {
                assert_eq!(entry.stmt_offset, Some(10));
                assert_eq!(entry.error_pos, Some(17));
                assert_eq!(entry.database.as_deref(), Some("main"));
                // The history keeps the plain message.
                assert_eq!(entry.error.as_deref(), Some("no such column: nope"));
            }
            other => panic!("{other:?}"),
        }
        // The cursor stays where it was.
        assert_eq!(tab.buffer.cursor(), cursor);
    }

    fn rows(from: i64, n: i64) -> Vec<Vec<Value>> {
        (from..from + n).map(|x| vec![Value::Int(x)]).collect()
    }

    fn run(id: u64, sql: &str) -> PendingRun {
        PendingRun::new(
            id,
            "t1".into(),
            "c".into(),
            "conn".into(),
            Language::Sql(Dialect::Sqlite),
            &[(sql.to_string(), 0)],
        )
    }

    #[test]
    fn draining_follows_its_run() {
        let mut tabs = Tabs::new();
        tabs.open_console();
        let tab = tabs.active_mut();
        let mut k = 0;
        // A superseded run being drained (F9 on its pending page).
        tab.stale.push(run(1, "select big"));
        tab.pending = Some(run(2, "select 2"));
        tab.running = Some(2);
        on_tab_event(tab, SessionEvent::Draining { run_id: 1 }, &mut k);
        assert_eq!(tab.draining, Some(1));
        // Its statement ends: the drain is over.
        let ev = SessionEvent::Failed {
            run_id: 1,
            index: 0,
            error: DbError::Cancelled,
            elapsed: Duration::ZERO,
        };
        on_tab_event(tab, ev, &mut k);
        assert_eq!(tab.draining, None);
        // A drain whose run reports nothing more (a page discarded quietly)
        // is over once a later run starts.
        on_tab_event(tab, SessionEvent::Draining { run_id: 2 }, &mut k);
        assert_eq!(tab.draining, Some(2));
        let ev = SessionEvent::Started {
            run_id: 3,
            index: 0,
            sql: "select 3".into(),
        };
        on_tab_event(tab, ev, &mut k);
        assert_eq!(tab.draining, None);
    }

    #[test]
    fn runs_that_never_start_are_recorded_cancelled() {
        let mut tabs = Tabs::new();
        tabs.open_console();
        let tab = tabs.active_mut();
        let mut k = 0;
        // Runs 1 and 2 replaced before the worker ran anything.
        for id in 1..=3 {
            tab.pending = Some(run(id, &format!("select {id}")));
            tab.running = Some(id);
            if id < 3 {
                assert!(tab.supersede().is_empty());
            }
        }
        // Run 3, dropped by a `Cancel` before it started (no `Started`).
        let ev = SessionEvent::Failed {
            run_id: 3,
            index: 0,
            error: DbError::Cancelled,
            elapsed: Duration::ZERO,
        };
        let (cmds, _) = on_tab_event(tab, ev, &mut k);
        let recorded: Vec<(&str, RunStatus)> = cmds
            .iter()
            .map(|c| match c {
                HistoryCommand::Append { key: None, entry } => (entry.sql.as_str(), entry.status),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            recorded,
            [
                ("select 1", RunStatus::Cancelled),
                ("select 2", RunStatus::Cancelled),
                ("select 3", RunStatus::Cancelled),
            ]
        );
        assert!(tab.stale.is_empty() && tab.running.is_none());
    }

    #[test]
    fn lost_or_dead_worker_ends_the_run_and_the_session() {
        for ev in [
            SessionEvent::Disconnected {
                error: DbError::ConnectionLost("eof".into()),
                tx_lost: true,
            },
            SessionEvent::WorkerDied {
                message: "boom".into(),
            },
        ] {
            let mut tabs = Tabs::new();
            tabs.open_console();
            let tab = tabs.active_mut();
            let mut next_key = 0;
            tab.pending = Some(run(1, "select 1"));
            tab.running = Some(1);
            let (_, status) = statement_event(
                tab,
                SessionEvent::Started {
                    run_id: 1,
                    index: 0,
                    sql: "select 1".into(),
                },
                &mut next_key,
            );
            assert!(status.is_none());
            tab.tx = TxState::Open;
            let (cmds, status) = on_tab_event(tab, ev, &mut next_key);
            // The statement in flight is recorded as failed, with the
            // status bar's message, and shown so in the grid.
            let Some((msg, MessageLevel::Error)) = status else {
                panic!("{status:?}");
            };
            match cmds.as_slice() {
                [HistoryCommand::Append { key: None, entry }] => {
                    assert_eq!(entry.status, RunStatus::Error);
                    assert_eq!(entry.error.as_deref(), Some(msg.as_str()));
                }
                other => panic!("{other:?}"),
            }
            assert!(tab.results.current().is_some_and(|t| t.rs.error.is_some()));
            assert!(tab.running.is_none() && tab.pending.is_none());
            assert!(tab.session.is_none());
            assert_eq!(tab.tx, TxState::Idle);
        }
    }

    #[test]
    fn lost_session_messages() {
        crate::i18n::init(crate::i18n::Locale::PtBr);
        let ended = |ev| {
            let mut tabs = Tabs::new();
            tabs.open_console();
            let (_, status) = on_tab_event(tabs.active_mut(), ev, &mut 0);
            status.unwrap().0
        };
        let lost = DbError::ConnectionLost("eof".into());
        let msg = ended(SessionEvent::Disconnected {
            error: lost.clone(),
            tx_lost: true,
        });
        assert_eq!(msg, format!("{} · {}", lost.localized(), tr(Msg::TxLost)));
        let msg = ended(SessionEvent::Disconnected {
            error: lost.clone(),
            tx_lost: false,
        });
        assert_eq!(msg, lost.localized());
        // A cancel that never answered says so, not "timed out connecting".
        let msg = ended(SessionEvent::Disconnected {
            error: DbError::CancelTimeout,
            tx_lost: false,
        });
        assert_eq!(msg, tr(Msg::CancelTimeout));
        let msg = ended(SessionEvent::WorkerDied {
            message: "boom".into(),
        });
        assert_eq!(msg, trf(Msg::WorkerDied, &[("message", &"boom")]));
    }

    #[test]
    fn session_state_events_reach_the_tab() {
        crate::i18n::init(crate::i18n::Locale::PtBr);
        let mut tabs = Tabs::new();
        tabs.open_console();
        let tab = tabs.active_mut();
        let mut k = 0;
        // A MySQL user typing `SET autocommit = 0`.
        let ev = SessionEvent::TxState {
            state: TxState::Idle,
            mode: TxMode::Manual,
        };
        assert_eq!(on_tab_event(tab, ev, &mut k).1, None);
        assert_eq!((tab.tx, tab.tx_mode), (TxState::Idle, TxMode::Manual));
        let ev = SessionEvent::CancelFailed {
            error: DbError::CancelFailed("refused".into()),
        };
        let status = on_tab_event(tab, ev, &mut k).1;
        assert_eq!(
            status,
            Some((
                trf(Msg::CancelFailed, &[("msg", &"refused")]),
                MessageLevel::Warning
            ))
        );
        let ev = SessionEvent::TxNotice(Msg::TxFailedRolledBack);
        let status = on_tab_event(tab, ev, &mut k).1;
        assert_eq!(
            status,
            Some((
                tr(Msg::TxFailedRolledBack).to_string(),
                MessageLevel::Warning
            ))
        );
        // Only a run the tab follows.
        let ev = SessionEvent::Draining { run_id: 1 };
        assert_eq!(on_tab_event(tab, ev, &mut k).1, None);
        assert_eq!(tab.draining, None);
        tab.running = Some(1);
        let ev = SessionEvent::Draining { run_id: 1 };
        on_tab_event(tab, ev, &mut k);
        assert_eq!(tab.draining, Some(1));
        let ev = SessionEvent::TxDone {
            op: crate::db::worker::TxOp::UseDatabase,
            result: Err(DbError::Query {
                message: "unknown database".into(),
                position: None,
            }),
        };
        let status = on_tab_event(tab, ev, &mut k).1;
        assert!(
            matches!(status, Some((_, MessageLevel::Error))),
            "{status:?}"
        );
        assert_eq!(tab.draining, None);
    }

    #[test]
    fn a_question_lives_as_long_as_its_run() {
        use crate::db::mongo::barrier::OpClass;
        let mut tabs = Tabs::new();
        tabs.open_console();
        let tab = tabs.active_mut();
        let mut key = 0;
        let asks = |run_id, question| SessionEvent::ConfirmOp {
            run_id,
            question,
            op: "db.c.drop".into(),
            class: OpClass::Destructive,
            detail: "test.c.drop()".into(),
            leaves_tx: false,
            saves_earlier: false,
            capped: false,
        };
        let shown = |tab: &EditorTab| tab.question.as_ref().map(|q| (q.run_id, q.question));
        let start = |tab: &mut EditorTab, id: u64| {
            tab.pending = Some(run(id, "db.c.drop()"));
            tab.running = Some(id);
            tab.question = None;
        };
        let mut on = |tab: &mut EditorTab, ev| {
            let _ = on_tab_event(tab, ev, &mut key);
        };

        start(tab, 2);
        // One of a run that was replaced is not shown.
        on(tab, asks(1, 7));
        assert_eq!(shown(tab), None);
        on(tab, asks(2, 8));
        assert_eq!(shown(tab), Some((2, 8)));
        // The end of an older run leaves it; its own takes it away.
        on(tab, failed(1));
        assert_eq!(shown(tab), Some((2, 8)));
        on(tab, failed(2));
        assert_eq!(shown(tab), None);

        start(tab, 3);
        on(tab, asks(3, 9));
        let _ = tab.supersede();
        assert_eq!(shown(tab), None);

        // `F9` was pressed before it came.
        start(tab, 4);
        tab.pending.as_mut().unwrap().cancel_requested = true;
        on(tab, asks(4, 10));
        assert_eq!(shown(tab), None);

        for ended in [
            SessionEvent::WorkerDied {
                message: "x".into(),
            },
            SessionEvent::Disconnected {
                error: DbError::Cancelled,
                tx_lost: false,
            },
            SessionEvent::ConnectFailed(DbError::Cancelled),
        ] {
            start(tab, 5);
            on(tab, asks(5, 11));
            assert_eq!(shown(tab), Some((5, 11)));
            on(tab, ended);
            assert_eq!(shown(tab), None);
        }
    }

    /// The time a question waits is left out of the duration of a statement whose session is
    /// closed, before the answer too.
    #[test]
    fn a_question_takes_no_time() {
        use crate::db::mongo::barrier::OpClass;
        let mut tabs = Tabs::new();
        tabs.open_console();
        let tab = tabs.active_mut();
        let sql = "db.c.drop()".to_string();
        for answered in [true, false] {
            tab.pending = Some(run(1, &sql));
            tab.running = Some(1);
            let started = SessionEvent::Started {
                run_id: 1,
                index: 0,
                sql: sql.clone(),
            };
            let asks = SessionEvent::ConfirmOp {
                run_id: 1,
                question: 1,
                op: "db.c.drop".into(),
                class: OpClass::Destructive,
                detail: sql.clone(),
                leaves_tx: false,
                saves_earlier: false,
                capped: false,
            };
            let _ = on_tab_event(tab, started, &mut 0);
            let _ = on_tab_event(tab, asks, &mut 0);
            std::thread::sleep(Duration::from_millis(300));
            if answered {
                assert!(tab.take_question().is_some());
                std::thread::sleep(Duration::from_millis(50));
            }
            let entry = tab.pending.as_mut().unwrap().interrupted().unwrap();
            let took = entry.duration_ms;
            assert!(
                (if answered { 50 } else { 0 }..250).contains(&took),
                "{took} ms"
            );
            tab.question = None;
        }
    }

    fn failed(run_id: u64) -> SessionEvent {
        SessionEvent::Failed {
            run_id,
            index: 0,
            error: DbError::Cancelled,
            elapsed: Duration::ZERO,
        }
    }

    #[test]
    fn minimum_versions_as_shown() {
        assert_eq!(minimum_version(Product::Postgres), "13");
        assert_eq!(minimum_version(Product::Mysql), "8.0");
        assert_eq!(minimum_version(Product::Mariadb), "10.6");
        assert_eq!(minimum_version(Product::Sqlite), "");
    }

    #[test]
    fn commit_and_rollback_say_so() {
        crate::i18n::init(crate::i18n::Locale::PtBr);
        let mut tabs = Tabs::new();
        tabs.open_console();
        let tab = tabs.active_mut();
        let done = |op| SessionEvent::TxDone { op, result: Ok(()) };
        let status = on_tab_event(tab, done(TxOp::Commit), &mut 0).1;
        assert_eq!(
            status,
            Some((tr(Msg::TxCommitted).to_string(), MessageLevel::Info))
        );
        let status = on_tab_event(tab, done(TxOp::Rollback), &mut 0).1;
        assert_eq!(
            status,
            Some((tr(Msg::TxRolledBack).to_string(), MessageLevel::Info))
        );
        assert_eq!(on_tab_event(tab, done(TxOp::SetMode), &mut 0).1, None);
    }

    #[test]
    fn extra_results_are_reported() {
        crate::i18n::init(crate::i18n::Locale::PtBr);
        let mut tabs = Tabs::new();
        tabs.open_console();
        let tab = tabs.active_mut();
        let mut k = 0;
        tab.pending = Some(run(1, "call p()"));
        tab.running = Some(1);
        let started = SessionEvent::Started {
            run_id: 1,
            index: 0,
            sql: "call p()".into(),
        };
        statement_event(tab, started, &mut k);
        let done = SessionEvent::Done {
            run_id: 1,
            index: 0,
            summary: crate::db::types::ExecSummary {
                kind: StatementKind::Other,
                rows_affected: None,
                extra_results: 2,
            },
            elapsed: Duration::ZERO,
            rows_fetched: 0,
        };
        let (_, status) = on_tab_event(tab, done, &mut k);
        assert_eq!(
            status,
            Some((
                trf(Msg::ExtraResultsDropped, &[("n", &2)]),
                MessageLevel::Warning
            ))
        );
    }

    #[test]
    fn rows_of_superseded_run_still_complete_its_first_page() {
        let mut tabs = Tabs::new();
        tabs.open_console();
        let tab = tabs.active_mut();
        let mut next_key = 0;
        tab.pending = Some(run(1, "select x from n"));
        tab.running = Some(1);
        for ev in [
            SessionEvent::Started {
                run_id: 1,
                index: 0,
                sql: "select x from n".into(),
            },
            SessionEvent::Columns {
                run_id: 1,
                columns: vec![Column {
                    name: "x".into(),
                    type_name: "INTEGER".into(),
                }],
            },
            SessionEvent::Rows {
                run_id: 1,
                rows: rows(1, 300),
                complete: false,
            },
        ] {
            let (cmds, _) = statement_event(tab, ev, &mut next_key);
            assert!(cmds.is_empty(), "{cmds:?}");
        }
        assert!(tab.supersede().is_empty());
        // A new run replaces it on screen.
        tab.pending = Some(run(2, "select 1"));
        tab.running = Some(2);
        let before = tab.results.clone();

        let ev = SessionEvent::Rows {
            run_id: 1,
            rows: rows(301, 200),
            complete: false,
        };
        let (cmds, status) = on_tab_event(tab, ev, &mut next_key);
        assert!(status.is_none());
        match cmds.as_slice() {
            [HistoryCommand::Append {
                key: Some(k),
                entry,
            }] => {
                assert_eq!(entry.rows, Some(500));
                assert!(entry.partial);
                assert_eq!(entry.status, RunStatus::Ok);
                assert_eq!(entry.sql, "select x from n");
                assert_eq!(tab.stale[0].statements[0].entry_key, Some(*k));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(tab.results, before);
        assert_eq!(tab.running, Some(2));
    }

    #[test]
    fn extend_columns_keeps_cursor_and_widths() {
        let mut tabs = Tabs::new();
        tabs.open_console();
        let tab = tabs.active_mut();
        let mut k = 0;
        tab.pending = Some(run(1, "find"));
        tab.running = Some(1);
        let col = |name: &str| Column {
            name: name.into(),
            type_name: String::new(),
        };
        for ev in [
            SessionEvent::Started {
                run_id: 1,
                index: 0,
                sql: "find".into(),
            },
            SessionEvent::Columns {
                run_id: 1,
                columns: vec![col("a")],
            },
            SessionEvent::Rows {
                run_id: 1,
                rows: rows(1, 2),
                complete: false,
            },
        ] {
            statement_event(tab, ev, &mut k);
        }
        let t = tab.results.current_mut().unwrap();
        t.grid.select(0, 0, false);
        t.grid.select(1, 0, true);
        let grid = t.grid;
        assert_eq!((grid.row, grid.col, grid.anchor), (1, 0, Some((0, 0))));

        let ev = SessionEvent::MoreColumns {
            run_id: 1,
            columns: vec![col("endereco_completo")],
        };
        let (cmds, status) = statement_event(tab, ev, &mut k);
        assert!(cmds.is_empty() && status.is_none());
        let t = tab.results.current().unwrap();
        // The cursor and the selection stay where they were.
        assert_eq!(t.grid, grid);
        assert_eq!(t.rs.columns().len(), 2);
        assert_eq!(t.rs.rows()[0], vec![Value::Int(1), Value::Missing]);
        assert!(t.rs.widths()[1] >= "endereco_completo".len() as u16);
        assert!(!t.rs.complete);

        // A stale run's columns do not touch the grid.
        let ev = SessionEvent::MoreColumns {
            run_id: 7,
            columns: vec![col("z")],
        };
        statement_event(tab, ev, &mut k);
        assert_eq!(tab.results.current().unwrap().rs.columns().len(), 2);
    }

    /// A tab whose run 1 loaded two full pages (1000 rows) of a query and
    /// waits for `FetchMore`; its entry was appended at the first page.
    /// Returns the entry's key.
    fn two_pages_loaded(tab: &mut EditorTab, next_key: &mut u64) -> u64 {
        tab.pending = Some(run(1, "select x from n"));
        tab.running = Some(1);
        let mut key = None;
        let events = [
            SessionEvent::Started {
                run_id: 1,
                index: 0,
                sql: "select x from n".into(),
            },
            SessionEvent::Columns {
                run_id: 1,
                columns: vec![Column {
                    name: "x".into(),
                    type_name: "INTEGER".into(),
                }],
            },
            SessionEvent::Rows {
                run_id: 1,
                rows: rows(1, 500),
                complete: false,
            },
        ];
        for ev in events {
            if let Some(HistoryCommand::Append { key: k, .. }) =
                statement_event(tab, ev, next_key).0.first()
            {
                key = *k;
            }
        }
        // The user scrolled to the end: a second page arrives.
        tab.fetching = true;
        let ev = SessionEvent::Rows {
            run_id: 1,
            rows: rows(501, 500),
            complete: false,
        };
        assert!(statement_event(tab, ev, next_key).0.is_empty());
        assert!(tab.page_pending());
        key.expect("appended at the first page")
    }

    #[test]
    fn superseding_a_pending_page_updates_its_entry() {
        let mut tabs = Tabs::new();
        tabs.open_console();
        let tab = tabs.active_mut();
        let mut next_key = 0;
        let key = two_pages_loaded(tab, &mut next_key);
        // The worker will discard this page quietly: update the entry now.
        assert_eq!(pending_page_update(tab), Some(stopped_update(key, 1000)));
        // Once only.
        assert_eq!(pending_page_update(tab), None);

        // A MongoDB statement, which may have written, reports its end: that
        // is what updates the entry.
        let tab = tabs.active_mut();
        let key = two_pages_loaded(tab, &mut next_key);
        tab.pending.as_mut().unwrap().lang = Language::MongoShell;
        assert_eq!(pending_page_update(tab), None);
        let run = tab.pending.as_mut().unwrap();
        assert_eq!(run.take_entry_key(0), Some(key));

        // A run still fetching gets its `Failed { Cancelled }`: no update.
        let tab = tabs.active_mut();
        let key = two_pages_loaded(tab, &mut next_key);
        tab.fetching = true;
        assert_eq!(pending_page_update(tab), None);
        assert_eq!(
            tab.pending.as_ref().unwrap().statements[0].entry_key,
            Some(key)
        );
    }

    #[test]
    fn closing_updates_entries_still_awaiting_their_outcome() {
        let mut tabs = Tabs::new();
        tabs.open_console();
        let tab = tabs.active_mut();
        let mut next_key = 0;
        let key = two_pages_loaded(tab, &mut next_key);
        // Nothing is reported after `Close`, not even for a fetching run.
        tab.fetching = true;
        assert_eq!(unreported_updates(tab), [stopped_update(key, 1000)]);
        assert!(unreported_updates(tab).is_empty());
        assert!(tab.close_session().is_empty());
    }

    fn update_done(run_id: u64, index: usize) -> SessionEvent {
        SessionEvent::Done {
            run_id,
            index,
            summary: crate::db::types::ExecSummary {
                kind: StatementKind::Update,
                rows_affected: Some(1),
                extra_results: 0,
            },
            elapsed: Duration::ZERO,
            rows_fetched: 0,
        }
    }

    #[test]
    fn cancelled_run_ends_at_the_write_that_completed_anyway() {
        let sqls = [
            "update t set x = 1".to_string(),
            "update t set x = 2".into(),
        ];
        let two = |id| {
            let with_offsets: Vec<(String, usize)> = sqls.iter().map(|s| (s.clone(), 0)).collect();
            PendingRun::new(
                id,
                "t1".into(),
                "c".into(),
                "conn".into(),
                Language::Sql(Dialect::Sqlite),
                &with_offsets,
            )
        };
        let started = |run_id, index: usize| SessionEvent::Started {
            run_id,
            index,
            sql: sqls[index].clone(),
        };
        let mut tabs = Tabs::new();
        tabs.open_console();
        let tab = tabs.active_mut();
        let mut next_key = 0;

        // Without F9, the first statement's Done leaves the run going.
        tab.pending = Some(two(1));
        tab.running = Some(1);
        statement_event(tab, started(1, 0), &mut next_key);
        statement_event(tab, update_done(1, 0), &mut next_key);
        assert_eq!(tab.running, Some(1));

        // F9 during the first write, which completes anyway: the worker
        // reports its Done and ends the run, so the run is over.
        tab.pending = Some(two(2));
        tab.running = Some(2);
        statement_event(tab, started(2, 0), &mut next_key);
        tab.pending.as_mut().unwrap().cancel_requested = true;
        let (cmds, _) = statement_event(tab, update_done(2, 0), &mut next_key);
        assert_eq!(cmds.len(), 1, "{cmds:?}");
        assert_eq!(tab.running, None);
        assert!(!tab.is_busy());
        // Had the worker started the next statement before seeing the
        // cancel, that one still reports, and is still recorded.
        statement_event(tab, started(2, 1), &mut next_key);
        let ev = SessionEvent::Failed {
            run_id: 2,
            index: 1,
            error: DbError::Cancelled,
            elapsed: Duration::ZERO,
        };
        let (cmds, status) = statement_event(tab, ev, &mut next_key);
        match cmds.as_slice() {
            [HistoryCommand::Append { key: None, entry }] => {
                assert_eq!(entry.status, RunStatus::Cancelled);
                assert_eq!(entry.sql, "update t set x = 2");
            }
            other => panic!("{other:?}"),
        }
        assert!(status.is_none(), "not shown: the run is over");
        assert!(tab.stale.iter().all(|r| r.run_id != 2));
    }
}
