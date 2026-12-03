//! EXPLAIN (design §6.4): `Ctrl+E` and `Alt+E`, the confirmation of an
//! ANALYZE that writes, and the plans the tab workers report.

use super::exec::RunConsent;
use super::tabs::EditorTab;
use super::App;
use crate::config::connections::ConnectionConfig;
use crate::db::types::{DriverKind, StatementKind};
use crate::db::worker::RunKind;
use crate::plan::Plan;
use crate::sql::{classify, Dialect};
use crate::ui::modal::{statement_start, Modal};

impl App {
    /// Explains the selection or the statement under the cursor on the
    /// active tab; with `analyze`, it runs and is undone afterwards (see
    /// [`App::run_active`]).
    pub(super) fn explain(&mut self, analyze: bool) {
        self.run_active(RunConsent::default(), RunKind::Explain { analyze });
    }

    /// Asks before an EXPLAIN ANALYZE of `statements` (lexed with
    /// `dialect`) on connection `cfg` when some of them write: an ANALYZE
    /// really runs them ([`Modal::ConfirmAnalyze`]); true when it asks.
    pub(super) fn ask_analyze(
        &mut self,
        cfg: &ConnectionConfig,
        dialect: Dialect,
        statements: &[String],
    ) -> bool {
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
}

/// The statements of `statements` (under `dialect`) that write, data or
/// schema (anything but a query, a data-modifying CTE included), as the
/// [`Modal::ConfirmAnalyze`] lists them.
fn analyze_items(statements: &[String], dialect: Dialect) -> Vec<String> {
    statements
        .iter()
        .filter(|s| classify(s, dialect) != StatementKind::Select)
        .map(|s| statement_start(s, dialect))
        .collect()
}

/// Statement `index` of the tab's current run was explained: its result
/// tab shows `plan`.
pub(super) fn show_plan(tab: &mut EditorTab, index: usize, plan: Plan) {
    let sql = tab
        .pending
        .as_ref()
        .and_then(|run| run.statements.get(index))
        .map(|st| st.sql.clone())
        .unwrap_or_default();
    tab.results.show_plan(index, &sql, plan);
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
