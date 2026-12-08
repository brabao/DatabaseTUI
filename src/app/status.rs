//! What the status bar's left side says (spec §8): the vim mode, then the
//! first of the message, the active tab's activity, its result's summary
//! and the key hint; the agent's open transaction comes last.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::keys::Action;
use super::App;
use crate::i18n::{tr, trf, Msg};
use crate::ui::result_panel::{summary, SummaryTone};
use crate::ui::statusbar::MessageLevel;

/// Between the left side's segments.
const GAP: &str = "   ";

impl App {
    /// The status bar's left side: the vim badge (with its pending keys),
    /// then the main segment.
    pub fn status_left(&self) -> Line<'static> {
        let th = &self.theme;
        let mut spans = Vec::new();
        if let Some((label, keys)) = self.vim_status() {
            spans.push(Span::styled(
                format!(" {label} "),
                Style::default()
                    .fg(th.on_accent)
                    .bg(th.accent)
                    .add_modifier(Modifier::BOLD),
            ));
            if !keys.is_empty() {
                spans.push(Span::styled(
                    format!(" {keys}"),
                    Style::default().fg(th.text),
                ));
            }
            spans.push(Span::raw(GAP));
        } else {
            spans.push(Span::raw(" "));
        }
        spans.extend(self.status_main());
        Line::from(spans)
    }

    /// The main segment: the first of the message, the activity, the
    /// summary and the hint.
    fn status_main(&self) -> Vec<Span<'static>> {
        let th = &self.theme;
        if let Some((m, level)) = &self.status {
            let color = match level {
                MessageLevel::Info => th.ok,
                MessageLevel::Warning => th.warning,
                MessageLevel::Error => th.error,
            };
            return vec![Span::styled(m.clone(), Style::default().fg(color))];
        }
        let tab = self.tabs.active();
        if tab.connecting {
            let text = self.bindings.connecting_hint(tab.connecting_via.as_deref());
            return vec![Span::styled(
                format!("{} {text}", self.spinner()),
                Style::default().fg(th.warning),
            )];
        }
        if tab.running.is_some() {
            let secs = tab
                .pending
                .as_ref()
                .and_then(|p| p.statements.first())
                .and_then(|s| s.started)
                .map_or(0, |t| t.elapsed().as_secs());
            return vec![Span::styled(
                format!("{} {} {secs} s", self.spinner(), tr(Msg::ResultRunning)),
                Style::default().fg(th.text),
            )];
        }
        if let Some((text, tone)) = tab.results.active().and_then(|r| summary(r, self.icons)) {
            let color = match tone {
                SummaryTone::Ok => th.ok,
                SummaryTone::Stopped => th.warning,
                SummaryTone::Error => th.error,
                SummaryTone::Plan => th.text,
            };
            return vec![Span::styled(text, Style::default().fg(color))];
        }
        let mut spans = Vec::new();
        for (i, (key, name)) in self
            .bindings
            .status_hint_parts(!self.buttons_on())
            .into_iter()
            .enumerate()
        {
            if i > 0 {
                spans.push(Span::raw(GAP));
            }
            spans.push(Span::styled(
                key,
                Style::default().fg(th.text).add_modifier(Modifier::BOLD),
            ));
            spans.push(Span::styled(
                format!(" {name}"),
                Style::default().fg(th.dim),
            ));
        }
        spans
    }

    /// The agent's open transaction on the active tab, with the keys that
    /// end it; empty when there is none.
    pub fn status_tail(&self) -> Line<'static> {
        let Some(n) = self.ai_transaction() else {
            return Line::default();
        };
        let open = if n == 1 {
            tr(Msg::AiTxOpenOne).to_string()
        } else {
            trf(Msg::AiTxOpen, &[("n", &n)])
        };
        let mut text = format!("● {open}");
        for a in [Action::Commit, Action::Rollback] {
            if let Some(k) = self.bindings.keys_label(a) {
                text.push_str(GAP);
                text.push_str(&format!("{k} {}", tr(a.title())));
            }
        }
        Line::styled(text, Style::default().fg(self.theme.warning))
    }
}
