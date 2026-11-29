//! Result grid actions of the [`App`]: copying the selected cell or range.

use super::App;
use crate::clipboard::CopyResult;
use crate::clipboard::OSC52_MAX;
use crate::db::types::{Column, Value};
use crate::export::{guess_table, CappedWriter, ExportOptions, Exporter, Format};
use crate::i18n::{tr, trf, Msg};
use crate::result::clamp_range;
use crate::sql::Dialect;
use crate::ui::modal::{CopyAsState, Modal};
use crate::ui::statusbar::MessageLevel;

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
        // Over the OSC 52 budget the copy cannot reach the terminal anyway:
        // stop formatting as soon as it is exceeded. With the system
        // clipboard in use there is no such limit and the whole text is
        // built here, synchronously.
        let cap = if self.clipboard.uses_system() {
            usize::MAX
        } else {
            OSC52_MAX / 4 * 3
        };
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
            Some((text, status)) => {
                if self.clipboard.copy(text) == CopyResult::TooLargeForTerminal {
                    self.set_status(tr(Msg::ClipboardTooLarge), MessageLevel::Warning);
                } else {
                    self.set_status(status, MessageLevel::Info);
                }
            }
            None => self.set_status(tr(Msg::ClipboardTooLarge), MessageLevel::Warning),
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
