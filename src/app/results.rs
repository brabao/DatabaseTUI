//! Result grid actions of the [`App`]: copying the selected cell or range.

use super::App;
use crate::clipboard::CopyResult;
use crate::export::{guess_table, to_string, ExportOptions};
use crate::i18n::{tr, trf, Msg};
use crate::result::selected_data;
use crate::sql::Dialect;
use crate::ui::modal::{CopyAsState, Modal};
use crate::ui::statusbar::MessageLevel;

/// Table name used in `INSERT` statements when the SQL gives none.
const DEFAULT_TABLE: &str = "my_table";

impl App {
    /// Result: copies the selected cell (its full value) or range (in the
    /// current copy format) of the result tab shown.
    pub(super) fn copy_selection(&mut self) {
        let dialect = self
            .tabs
            .active()
            .connection_id
            .as_deref()
            .and_then(|id| self.store.get(id))
            .map_or(Dialect::Generic, |c| Dialect::for_kind(c.kind));
        let Some(tab) = self.tabs.active().results.active() else {
            return self.nothing_to_copy();
        };
        if tab.rs.error.is_some() {
            return self.nothing_to_copy();
        }
        let (columns, rows) = selected_data(&tab.rs, &tab.grid.selection());
        let (Some(first), true) = (rows.first(), !columns.is_empty()) else {
            return self.nothing_to_copy();
        };
        let (text, status) = if rows.len() == 1 && columns.len() == 1 {
            (
                first[0].full_text().into_owned(),
                tr(Msg::CopiedCell).to_string(),
            )
        } else {
            let opts = ExportOptions {
                headers: self.copy_headers,
                table: guess_table(&tab.sql, dialect).unwrap_or_else(|| DEFAULT_TABLE.into()),
                dialect,
            };
            let text = to_string(self.copy_format, &opts, &columns, &rows);
            let status = trf(
                Msg::CopiedRows,
                &[("n", &rows.len()), ("format", &self.copy_format.label())],
            );
            (text, status)
        };
        if self.clipboard.copy(text) == CopyResult::TooLargeForTerminal {
            self.set_status(tr(Msg::ClipboardTooLarge), MessageLevel::Warning);
        } else {
            self.set_status(status, MessageLevel::Info);
        }
    }

    /// Result: opens the "Copy as…" dialog with the current copy settings.
    pub(super) fn open_copy_as(&mut self) {
        self.modal = Some(Modal::CopyAs(CopyAsState {
            format: self.copy_format,
            headers: self.copy_headers,
        }));
    }

    fn nothing_to_copy(&mut self) {
        self.set_status(tr(Msg::NothingToCopy), MessageLevel::Warning);
    }
}
