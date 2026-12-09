//! The dialog that asks for the values of a run's query parameters
//! ([`crate::sql::params`]) before it runs.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::{cut, field_view, Modal, ModalOutcome};
use crate::db::worker::RunKind;
use crate::i18n::{tr, trf, Msg};
use crate::ui::theme::Theme;

/// Width of the dialog.
pub(super) const PARAMS_WIDTH: u16 = 70;

/// Most fields on screen at once; the rest scroll with the focus.
pub(super) const PARAMS_SHOWN: usize = 10;

/// Rows before the first field: the note on literal values and a blank.
const PARAMS_HEAD: usize = 2;

/// State of [`Modal::Params`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParamsState {
    /// Id of the tab whose run waits.
    pub tab: u64,
    /// What the run does.
    pub kind: RunKind,
    /// The run's statements as written, which the values are for: a run of
    /// other statements asks again.
    pub statements: Vec<String>,
    /// Each parameter's label and the value typed so far.
    pub fields: Vec<(String, String)>,
    /// Index of the field being typed in.
    pub focus: usize,
    /// The part of the statement the run runs (its text and byte offset),
    /// when one was chosen in the [`Modal::RunPart`]: the run goes on with
    /// it.
    pub part: Option<(String, usize)>,
}

impl ParamsState {
    /// The first field on screen, so that the focused one is.
    fn top(&self) -> usize {
        self.focus.saturating_sub(PARAMS_SHOWN - 1)
    }

    /// The fields on screen.
    fn shown(&self) -> usize {
        self.fields.len().min(PARAMS_SHOWN)
    }

    /// Rows inside the dialog: the note, a blank, the fields on screen and,
    /// when some are not, the line that says which are.
    pub(super) fn rows(&self) -> usize {
        PARAMS_HEAD + self.shown() + usize::from(self.fields.len() > PARAMS_SHOWN)
    }

    /// The width of the widest label (at most half the dialog).
    fn label_width(&self) -> usize {
        self.fields
            .iter()
            .map(|(label, _)| unicode_width::UnicodeWidthStr::width(label.as_str()))
            .max()
            .unwrap_or(0)
            .min(usize::from(PARAMS_WIDTH / 2))
    }

    /// The focused field's cursor: its column and row inside the dialog
    /// `width` columns wide.
    pub(super) fn cursor(&self, width: usize) -> Option<(usize, usize)> {
        let (_, value) = self.fields.get(self.focus)?;
        let label_w = self.label_width();
        let shown = field_view(value, width.saturating_sub(label_w + 1));
        let col = label_w + 1 + unicode_width::UnicodeWidthStr::width(shown.as_str());
        Some((col, PARAMS_HEAD + self.focus - self.top()))
    }

    /// The dialog's lines, `width` columns wide.
    pub(super) fn lines(&self, t: &Theme, width: usize) -> Vec<Line<'static>> {
        let text = Style::default().fg(t.text);
        let mut out = vec![
            Line::styled(cut(tr(Msg::ParamsNote), width), Style::default().fg(t.dim)),
            Line::default(),
        ];
        let label_w = self.label_width();
        let room = width.saturating_sub(label_w + 1);
        let top = self.top();
        for (i, (label, value)) in self.fields.iter().enumerate().skip(top).take(PARAMS_SHOWN) {
            let label_style = if i == self.focus {
                Style::default().fg(t.accent).add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(t.accent)
            };
            let label = cut(label, label_w);
            let pad = label_w.saturating_sub(unicode_width::UnicodeWidthStr::width(label.as_str()));
            out.push(Line::from(vec![
                Span::styled(format!("{label}{} ", " ".repeat(pad)), label_style),
                Span::styled(field_view(value, room), text),
            ]));
        }
        if self.fields.len() > PARAMS_SHOWN {
            let more = trf(
                Msg::ParamsMore,
                &[
                    ("from", &(top + 1)),
                    ("to", &(top + self.shown())),
                    ("n", &self.fields.len()),
                ],
            );
            out.push(Line::styled(more, Style::default().fg(t.dim)));
        }
        out
    }

    /// Adds pasted text to the focused field (control characters, line
    /// breaks included, left out).
    pub(super) fn paste(&mut self, text: &str) {
        if let Some((_, value)) = self.fields.get_mut(self.focus) {
            value.extend(text.chars().filter(|c| !c.is_control()));
        }
    }
}

impl Modal {
    /// The keys of [`Modal::Params`]; `None` for other dialogs.
    pub(super) fn params_key(&mut self, key: &KeyEvent) -> Option<ModalOutcome> {
        let Modal::Params(st) = self else {
            return None;
        };
        let n = st.fields.len().max(1);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let typing = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        match key.code {
            KeyCode::Esc => return Some(ModalOutcome::Close),
            KeyCode::Enter => return Some(ModalOutcome::RunWithParams),
            KeyCode::Tab | KeyCode::Down => st.focus = (st.focus + 1) % n,
            KeyCode::BackTab | KeyCode::Up => st.focus = (st.focus + n - 1) % n,
            KeyCode::Backspace => {
                if let Some((_, value)) = st.fields.get_mut(st.focus) {
                    value.pop();
                }
            }
            KeyCode::Char('u') if ctrl => {
                if let Some((_, value)) = st.fields.get_mut(st.focus) {
                    value.clear();
                }
            }
            KeyCode::Char(c) if typing => {
                if let Some((_, value)) = st.fields.get_mut(st.focus) {
                    value.push(c);
                }
            }
            _ => {}
        }
        Some(ModalOutcome::Stay)
    }
}
