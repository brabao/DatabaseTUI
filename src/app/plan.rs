//! EXPLAIN (design §6.4): `Ctrl+E` and `Alt+E`, the confirmation of an
//! ANALYZE that writes, and the plans the tab workers report.

use super::exec::RunConsent;
use super::layout::compute;
use super::nav::{half, Nav, NavInput};
use super::tabs::EditorTab;
use super::App;
use crate::clipboard::CopyResult;
use crate::config::connections::ConnectionConfig;
use crate::db::types::{DriverKind, StatementKind};
use crate::db::worker::RunKind;
use crate::i18n::{tr, Msg};
use crate::plan::Plan;
use crate::result::PlanTab;
use crate::sql::{classify, Dialect};
use crate::ui::modal::{statement_start, Modal};
use crate::ui::plan_view;
use crate::ui::statusbar::MessageLevel;

impl App {
    /// Explains the selection or the statement under the cursor on the
    /// active tab; with `analyze`, it runs and is undone afterwards (see
    /// [`App::run_active`]).
    pub(super) fn explain(&mut self, analyze: bool) {
        self.run_active(RunConsent::default(), RunKind::Explain { analyze });
    }

    /// Asks before an EXPLAIN ANALYZE of `statements` (lexed with
    /// `dialect`) on connection `cfg` when some of them write: an ANALYZE
    /// really runs them ([`Modal::ConfirmAnalyze`]); true when it asks. Never
    /// on SQLite, which runs nothing, nor on ClickHouse, whose session
    /// refuses the ANALYZE of a write (nothing there undoes it).
    pub(super) fn ask_analyze(
        &mut self,
        cfg: &ConnectionConfig,
        dialect: Dialect,
        statements: &[String],
    ) -> bool {
        // SQLite has no ANALYZE: it answers the estimate and runs nothing.
        if cfg.kind == DriverKind::Sqlite {
            return false;
        }
        // ClickHouse cannot undo a write: the session refuses it.
        if !cfg.kind.manual_transactions() {
            return false;
        }
        let items = analyze_items(statements, dialect);
        if items.is_empty() {
            return false;
        }
        let tab = self.tabs.active().id;
        self.confirming_run = Some(statements.to_vec());
        self.modal = Some(Modal::ConfirmAnalyze {
            tab,
            items,
            production: cfg.production,
            mysql: matches!(cfg.kind, DriverKind::Mysql | DriverKind::Mariadb),
        });
        true
    }

    /// Whether the result tab shown holds a plan.
    pub(super) fn shows_plan(&self) -> bool {
        self.tabs
            .active()
            .results
            .active()
            .is_some_and(|t| t.plan.is_some())
    }

    /// The plan of the result tab shown.
    fn shown_plan(&mut self) -> Option<&mut PlanTab> {
        self.tabs
            .active_mut()
            .results
            .active_mut()
            .and_then(|t| t.plan.as_deref_mut())
    }

    /// Plan: applies `edit` to the plan shown (nothing when there is none,
    /// as when an action of the palette runs on a grid).
    pub(super) fn plan_edit(&mut self, edit: fn(&mut PlanTab)) {
        if let Some(plan) = self.shown_plan() {
            edit(plan);
        }
    }

    /// Plan: moves the cursor of the plan shown (or scrolls its raw text).
    pub(super) fn plan_nav(&mut self, n: NavInput) {
        let area = compute(self.area, &self.vis, &self.sizes)
            .bottom
            .unwrap_or_default();
        let tab = self.tabs.active_mut();
        let strip = usize::from(tab.results.len() > 1);
        let inner = usize::from(area.height).saturating_sub(2 + strip);
        let Some(plan) = tab.results.active_mut().and_then(|t| t.plan.as_deref_mut()) else {
            return;
        };
        let page = plan_view::body_rows(inner, plan).max(1);
        let count = isize::try_from(n.count).unwrap_or(isize::MAX);
        match n.nav {
            Nav::Up => plan.move_by(-count),
            Nav::Down => plan.move_by(count),
            Nav::PageUp => plan.page(-count, page),
            Nav::PageDown => plan.page(count, page),
            Nav::HalfPageUp => plan.page(-count, half(page)),
            Nav::HalfPageDown => plan.page(count, half(page)),
            Nav::Home | Nav::Top | Nav::FirstRow => plan.home(),
            Nav::End | Nav::Bottom | Nav::LastRow => plan.end(),
            Nav::Row(row) => plan.go_to(row.saturating_sub(1)),
            // `←` and `→` are the collapse and expand actions.
            Nav::Left | Nav::Right => {}
        }
    }

    /// Plan: shows every attribute of the node under the cursor.
    pub(super) fn plan_details(&mut self) {
        let view = self
            .shown_plan()
            .and_then(|p| p.selected())
            .map(plan_view::details_view);
        match view {
            Some(view) => self.modal = Some(Modal::TextView(view)),
            None => self.set_status(tr(Msg::PlanNoNode), MessageLevel::Warning),
        }
    }

    /// Plan: copies the raw text of the plan shown.
    pub(super) fn plan_copy_raw(&mut self) {
        let Some(text) = self.shown_plan().map(|p| p.raw_text().to_string()) else {
            return;
        };
        if self.clipboard.copy(text) == CopyResult::TooLargeForTerminal {
            self.set_status(tr(Msg::ClipboardTooLarge), MessageLevel::Warning);
        } else {
            self.set_status(tr(Msg::CopiedPlan), MessageLevel::Info);
        }
    }
}

/// The statements of `statements` (under `dialect`) that write, data or
/// schema (anything but a query, a data-modifying CTE included), as the
/// [`Modal::ConfirmAnalyze`] lists them.
fn analyze_items(statements: &[String], dialect: Dialect) -> Vec<String> {
    statements
        .iter()
        .filter(|s| writes(s, dialect))
        .map(|s| statement_start(s, dialect))
        .collect()
}

/// Whether statement `sql` (under `dialect`) writes, data or schema:
/// anything but a query, a data-modifying CTE included. An ANALYZE of it
/// asks first, and its plan's title says it was undone.
fn writes(sql: &str, dialect: Dialect) -> bool {
    classify(sql, dialect) != StatementKind::Select
}

/// Statement `index` of the tab's current run was explained: its result
/// tab shows `plan`, marked as undone when the statement writes.
pub(super) fn show_plan(tab: &mut EditorTab, index: usize, plan: Plan) {
    let (sql, writes) = tab
        .pending
        .as_ref()
        .and_then(|run| {
            let sql = &run.statements.get(index)?.sql;
            Some((sql.clone(), writes(sql, run.dialect)))
        })
        .unwrap_or_default();
    tab.results.show_plan(index, &sql, plan, writes);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analyze_items_are_the_writes() {
        let statements = [
            "select 1".to_string(),
            "-- c\nupdate t\n  set x = 1".to_string(),
            "with d as (delete from t returning *) select * from d".to_string(),
            "with x as (select 1) select * from x".to_string(),
            "create table u(x int)".to_string(),
        ];
        assert_eq!(
            analyze_items(&statements, Dialect::Postgres),
            [
                "update t set x = 1",
                "with d as (delete from t returning *) select * from d",
                "create table u(x int)",
            ]
        );
        assert!(analyze_items(&statements[..1], Dialect::Postgres).is_empty());
    }
}
