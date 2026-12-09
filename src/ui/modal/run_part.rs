//! The dialog that asks which part of a statement the Run runs: a
//! subquery, a CTE body or the whole statement ([`crate::sql::parts_at`]).

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;

use super::{cut, ModalOutcome};
use crate::db::worker::RunKind;
use crate::ui::theme::Theme;

/// Width of the dialog.
pub(super) const RUN_PART_WIDTH: u16 = 70;

/// State of [`Modal::RunPart`](super::Modal::RunPart).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunPartState {
    /// Id of the tab whose run waits.
    pub tab: u64,
    /// What the run does.
    pub kind: RunKind,
    /// The parts to choose from, innermost first; the last is the whole
    /// statement.
    pub items: Vec<RunPartItem>,
    /// Index of the highlighted item.
    pub selected: usize,
}

/// One part of a [`RunPartState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunPartItem {
    /// The text as shown: `name: ` for a CTE, then the text on one line
    /// (whitespace runs collapsed to one space).
    pub label: String,
    /// The part's text, exactly as in the buffer.
    pub sql: String,
    /// Byte offset of `sql` in the buffer.
    pub offset: usize,
}

impl RunPartItem {
    /// The item for `sql` at byte `offset` of the buffer, of the CTE
    /// `cte` when it is a CTE body.
    pub fn new(sql: &str, offset: usize, cte: Option<&str>) -> RunPartItem {
        let text = sql.split_whitespace().collect::<Vec<_>>().join(" ");
        RunPartItem {
            label: match cte {
                Some(name) => format!("{name}: {text}"),
                None => text,
            },
            sql: sql.to_string(),
            offset,
        }
    }
}

impl RunPartState {
    /// The dialog's keys (`Esc` is handled by every dialog).
    pub(super) fn handle_key(&mut self, key: &KeyEvent) -> ModalOutcome {
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                self.selected = self.selected.saturating_sub(1);
                ModalOutcome::Stay
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.selected = (self.selected + 1).min(self.items.len().saturating_sub(1));
                ModalOutcome::Stay
            }
            KeyCode::Enter if !self.items.is_empty() => ModalOutcome::RunPart,
            _ => ModalOutcome::Stay,
        }
    }

    /// The dialog's rows, each cut to `width` columns.
    pub(super) fn lines(&self, t: &Theme, width: usize) -> Vec<Line<'static>> {
        let text = Style::default().fg(t.text);
        self.items
            .iter()
            .enumerate()
            .map(|(i, item)| {
                let mut st = text;
                if i == self.selected {
                    st = st.bg(t.selection_bg).add_modifier(Modifier::BOLD);
                }
                // A space on each side, as the connection picker.
                let label = cut(&item.label, width.saturating_sub(2));
                Line::styled(format!(" {label} "), st)
            })
            .collect()
    }
}
