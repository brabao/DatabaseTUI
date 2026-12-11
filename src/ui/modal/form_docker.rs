//! The connection form's Docker part (design
//! `2026-12-11-conexoes-docker-design.md` §8): what the scan of the local
//! containers found, and the container list the form draws in place of its
//! fields while it is open.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use unicode_width::UnicodeWidthStr;

use super::connection_form::{ConnectionFormState, FormField};
use super::ModalOutcome;
use crate::docker::Candidate;
use crate::i18n::{tr, Msg};
use crate::ui::icons::{glyph, Icon, IconSet};
use crate::ui::theme::Theme;

/// What the scan of the local Docker found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum DockerScan {
    /// Not answered yet.
    #[default]
    Pending,
    /// Docker is not installed, not running, or did not answer in time.
    Unavailable,
    /// The database containers, sorted as listed.
    Found(Vec<Candidate>),
}

impl DockerScan {
    /// The containers found (none until found).
    pub fn list(&self) -> &[Candidate] {
        match self {
            DockerScan::Found(v) => v,
            DockerScan::Pending | DockerScan::Unavailable => &[],
        }
    }
}

/// A key while the list is open: `↑`/`↓` move, `Enter` picks (a container
/// without a published port is refused with a hint). `Esc` is the modal's.
pub(super) fn list_key(form: &mut ConnectionFormState, key: KeyEvent) -> ModalOutcome {
    let len = form.docker.list().len();
    let Some(at) = form.docker_picker else {
        return ModalOutcome::Stay;
    };
    match key.code {
        KeyCode::Up => form.docker_picker = Some(at.saturating_sub(1)),
        KeyCode::Down if len > 0 => form.docker_picker = Some((at + 1).min(len - 1)),
        KeyCode::Enter => match form.docker.list().get(at).cloned() {
            Some(c) if c.selectable => {
                form.apply_candidate(&c);
                form.docker_picker = None;
                // Off the Container row, whose Enter opens the list: the
                // next Enter saves.
                form.field = FormField::Name;
            }
            Some(_) => form.error = Some(Msg::FormDockerUnpublished),
            None => {}
        },
        _ => {}
    }
    ModalOutcome::Stay
}

/// What a container's last column says: where it is published, or why it
/// is not.
fn status(c: &Candidate) -> String {
    match (c.running, c.port) {
        (true, Some(port)) => format!("{}:{port}", c.host),
        (true, None) => tr(Msg::FormDockerNoPort).to_string(),
        (false, _) => tr(Msg::FormDockerStopped).to_string(),
    }
}

/// The list's rows, `width` columns wide: one per container, the
/// highlighted one marked, those that cannot be picked dim; or the line
/// saying why there is none.
pub(super) fn list_lines(
    f: &ConnectionFormState,
    t: &Theme,
    icons: IconSet,
    width: usize,
) -> Vec<Line<'static>> {
    let dim = Style::default().fg(t.dim);
    let list = match &f.docker {
        DockerScan::Pending => return vec![Line::styled(tr(Msg::FormDockerSearching), dim)],
        DockerScan::Unavailable => {
            return vec![Line::styled(tr(Msg::FormDockerUnavailable), dim)];
        }
        DockerScan::Found(v) if v.is_empty() => {
            return vec![Line::styled(tr(Msg::FormDockerNone), dim)];
        }
        DockerScan::Found(v) => v,
    };
    let label_w = list
        .iter()
        .map(|c| c.label.width())
        .max()
        .unwrap_or(0)
        .min(24);
    let image_w = list
        .iter()
        .map(|c| c.image.width())
        .max()
        .unwrap_or(0)
        .min(18);
    list.iter()
        .enumerate()
        .map(|(i, c)| {
            let mut style = if c.selectable {
                Style::default().fg(t.text)
            } else {
                dim
            };
            if f.docker_picker == Some(i) {
                style = style.bg(t.selection_bg).add_modifier(Modifier::BOLD);
            }
            let icon = glyph(icons, Icon::Engine(c.kind))
                .map(|g| format!("{g} "))
                .unwrap_or_default();
            let text = format!(
                " {icon}{}  {}  {} ",
                pad(&c.label, label_w),
                pad(&c.image, image_w),
                status(c)
            );
            let (mark, mark_style) = if c.running {
                ("●", Style::default().fg(t.ok))
            } else {
                ("○", dim)
            };
            Line::from(vec![
                Span::styled(mark, mark_style),
                Span::styled(super::cut(&text, width.saturating_sub(1)), style),
            ])
        })
        .collect()
}

/// `s` cut or padded to `w` columns.
fn pad(s: &str, w: usize) -> String {
    let cut = super::cut(s, w);
    let used = cut.width();
    format!("{cut}{}", " ".repeat(w.saturating_sub(used)))
}
