//! The dialogs of SSH logins: an unknown host key, and the passphrase,
//! password and keyboard-interactive questions.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::{cut, field_view, Modal, ModalOutcome, PasswordInput};
use crate::i18n::{tr, Msg};
use crate::ssh::HopLabel;
use crate::ui::theme::Theme;

impl Modal {
    /// The keys of the SSH dialogs; `None` for other dialogs.
    pub(super) fn ssh_key(&mut self, key: &KeyEvent) -> Option<ModalOutcome> {
        let typing = !key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        let outcome = match self {
            Modal::SshHostKey { .. } => match key.code {
                KeyCode::Char('y' | 'Y') if typing => ModalOutcome::SshTrust,
                KeyCode::Char('n' | 'N') if typing => ModalOutcome::SshDecline,
                KeyCode::Esc => ModalOutcome::SshDecline,
                _ => ModalOutcome::Stay,
            },
            Modal::SshPrompt { fields, focus, .. } => {
                let n = fields.len().max(1);
                match key.code {
                    KeyCode::Esc => return Some(ModalOutcome::SshDecline),
                    KeyCode::Enter => return Some(ModalOutcome::SshSubmit),
                    KeyCode::Tab => *focus = (*focus + 1) % n,
                    KeyCode::BackTab => *focus = (*focus + n - 1) % n,
                    KeyCode::Backspace => {
                        if let Some((_, _, input)) = fields.get_mut(*focus) {
                            input.pop();
                        }
                    }
                    KeyCode::Char(c) if typing => {
                        if let Some((_, _, input)) = fields.get_mut(*focus) {
                            input.push(c);
                        }
                    }
                    _ => {}
                }
                ModalOutcome::Stay
            }
            _ => return None,
        };
        Some(outcome)
    }
}

/// Width of the SSH dialogs.
pub(super) const SSH_WIDTH: u16 = 70;

/// Most rows an SSH question's instruction takes.
const SSH_INSTRUCTION_ROWS: usize = 6;

/// Where the parts of a [`Modal::SshPrompt`] go, in rows of its inside.
pub(super) struct SshPromptLayout {
    /// The first field's row.
    pub(super) first_field: usize,
    /// All the rows.
    pub(super) rows: usize,
}

/// The rows of an SSH question's instruction, cut at [`SSH_WIDTH`] (hard
/// wraps, so the rows are known before drawing) and at
/// [`SSH_INSTRUCTION_ROWS`].
pub(super) fn instruction_rows(instruction: &str) -> Vec<String> {
    use unicode_width::UnicodeWidthChar;
    let width = usize::from(SSH_WIDTH - 4);
    let mut rows = Vec::new();
    for line in instruction.lines() {
        let mut row = String::new();
        let mut used = 0;
        for c in line.chars() {
            let w = c.width().unwrap_or(0);
            if used + w > width {
                rows.push(std::mem::take(&mut row));
                used = 0;
            }
            row.push(c);
            used += w;
        }
        rows.push(row);
    }
    if rows.len() > SSH_INSTRUCTION_ROWS {
        rows.truncate(SSH_INSTRUCTION_ROWS);
        if let Some(last) = rows.last_mut() {
            last.push('…');
        }
    }
    rows
}

/// The layout of a [`Modal::SshPrompt`]: the instruction and a blank line
/// (when there is one), the fields, then a blank line and the refused
/// answer's notice (`retry`).
pub(super) fn ssh_prompt_layout(instruction: &str, fields: usize, retry: bool) -> SshPromptLayout {
    let instruction = instruction_rows(instruction).len();
    let first_field = if instruction == 0 { 0 } else { instruction + 1 };
    SshPromptLayout {
        first_field,
        rows: first_field + fields.max(1) + if retry { 2 } else { 0 },
    }
}

/// The width of the widest label of an SSH question's fields (at most
/// half the dialog).
pub(super) fn ssh_label_width(fields: &[(String, bool, PasswordInput)]) -> usize {
    fields
        .iter()
        .map(|(label, _, _)| unicode_width::UnicodeWidthStr::width(label.as_str()))
        .max()
        .unwrap_or(0)
        .min(usize::from(SSH_WIDTH / 2))
}

/// The answer of an SSH question's field as shown in `room` columns: the
/// text when it may be shown (`echo`), else one `•` per character.
pub(super) fn ssh_field_shown(input: &PasswordInput, echo: bool, room: usize) -> String {
    if echo {
        field_view(input.0.expose(), room)
    } else {
        field_view(&"•".repeat(input.char_count()), room)
    }
}

/// The lines of a [`Modal::SshPrompt`] `width` columns wide.
pub(super) fn ssh_prompt_lines(
    instruction: &str,
    fields: &[(String, bool, PasswordInput)],
    focus: usize,
    retry: bool,
    t: &Theme,
    width: usize,
) -> Vec<Line<'static>> {
    let text = Style::default().fg(t.text);
    let mut out: Vec<Line> = instruction_rows(instruction)
        .into_iter()
        .map(|row| Line::styled(row, text))
        .collect();
    if !out.is_empty() {
        out.push(Line::default());
    }
    let label_w = ssh_label_width(fields);
    let room = width.saturating_sub(label_w + 1);
    for (i, (label, echo, input)) in fields.iter().enumerate() {
        let label_style = if i == focus && fields.len() > 1 {
            Style::default().fg(t.accent).add_modifier(Modifier::BOLD)
        } else {
            text
        };
        let label = cut(label, label_w);
        let pad = label_w.saturating_sub(unicode_width::UnicodeWidthStr::width(label.as_str()));
        out.push(Line::from(vec![
            Span::styled(format!("{label}{} ", " ".repeat(pad)), label_style),
            Span::styled(ssh_field_shown(input, *echo, room), text),
        ]));
    }
    if retry {
        out.push(Line::default());
        out.push(Line::styled(
            tr(Msg::SshAnswerRefused),
            Style::default().fg(t.warning),
        ));
    }
    out
}

/// What the [`Modal::SshHostKey`] shows.
pub(super) struct HostKeyView<'a> {
    pub(super) hop: &'a HopLabel,
    pub(super) name: &'a str,
    pub(super) algorithm: &'a str,
    pub(super) fingerprint: &'a str,
    pub(super) save_to: &'a std::path::Path,
}

/// The lines of a [`Modal::SshHostKey`] `width` columns wide: one per
/// detail (values cut to fit; a path keeps its end), a blank line and the
/// question.
pub(super) fn host_key_lines(v: HostKeyView<'_>, t: &Theme, width: usize) -> Vec<Line<'static>> {
    let labels = [
        Msg::SshHostKeyHost,
        Msg::SshHostKeyAlgorithm,
        Msg::SshHostKeyFingerprint,
        Msg::SshHostKeySaveTo,
    ];
    let label_w = labels
        .iter()
        .map(|m| unicode_width::UnicodeWidthStr::width(tr(*m)))
        .max()
        .unwrap_or(0);
    let room = width.saturating_sub(label_w + 1);
    let row = |label: &str, value: String, style: Style| {
        let pad = label_w.saturating_sub(unicode_width::UnicodeWidthStr::width(label));
        Line::from(vec![
            Span::styled(
                format!("{label}{} ", " ".repeat(pad)),
                Style::default().fg(t.dim),
            ),
            Span::styled(value, style),
        ])
    };
    let text = Style::default().fg(t.text);
    let mut out = vec![row(tr(Msg::SshHostKeyHost), cut(v.name, room), text)];
    if let Some(via) = &v.hop.via {
        let via = crate::i18n::trf(Msg::SshHostKeyVia, &[("via", via)]);
        out.push(row("", cut(&via, room), text));
    }
    out.push(row(
        tr(Msg::SshHostKeyAlgorithm),
        cut(v.algorithm, room),
        text,
    ));
    out.push(row(
        tr(Msg::SshHostKeyFingerprint),
        cut(v.fingerprint, room),
        Style::default().fg(t.text).add_modifier(Modifier::BOLD),
    ));
    let file = if v.save_to.as_os_str().is_empty() {
        cut(tr(Msg::SshHostKeyNoFile), room)
    } else {
        field_view(&v.save_to.display().to_string(), room + 1)
    };
    out.push(row(tr(Msg::SshHostKeySaveTo), file, text));
    out.push(Line::default());
    out.push(Line::styled(
        tr(Msg::SshHostKeyQuestion),
        Style::default().fg(t.warning).add_modifier(Modifier::BOLD),
    ));
    out
}
