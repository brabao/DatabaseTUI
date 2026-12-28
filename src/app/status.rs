//! What the status bar's left side says (spec §8): the vim mode, then the
//! first of the message, a question waiting in another tab, the active
//! tab's activity, its result's summary and the key hint; the agent's open
//! transaction comes last. After the summary, while the Result panel shows
//! a grid with several cells selected, come the selection's aggregates.

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::keys::Action;
use super::layout::BottomTab;
use super::tabs::EditorTab;
use super::App;
use crate::aggregate::Aggregates;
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

    /// The main segment: the first of the message, the question the tab waits
    /// on, the one waiting in another tab, the activity, the summary and the hint.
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
        // A script in the background that waits for a yes would wait for
        // ever unnoticed.
        let asks = |t: &&EditorTab| t.id != tab.id && t.question.is_some();
        if tab.question.is_some() {
            // Its dialog may be behind another one.
            return vec![Span::styled(
                tr(Msg::MongoWaiting),
                Style::default().fg(th.warning),
            )];
        }
        if let Some(t) = self.tabs.iter().find(asks) {
            return vec![Span::styled(
                trf(Msg::MongoQuestionWaiting, &[("title", &t.title)]),
                Style::default().fg(th.warning),
            )];
        }
        if let Some((title, key)) = self.ai_question_elsewhere() {
            return vec![Span::styled(
                trf(Msg::AiQuestionWaiting, &[("title", &title), ("key", &key)]),
                Style::default().fg(th.warning),
            )];
        }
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
                .map_or(0, |run| run.running_time().as_secs());
            let mut spans = vec![Span::styled(
                format!("{} {} {secs} s", self.spinner(), tr(Msg::ResultRunning)),
                Style::default().fg(th.text),
            )];
            // A paged result waits here for its next page, selectable.
            spans.extend(self.selection_segment());
            return spans;
        }
        if let Some((text, tone)) = tab.results.active().and_then(|r| summary(r, self.icons)) {
            let color = match tone {
                SummaryTone::Ok => th.ok,
                SummaryTone::Stopped => th.warning,
                SummaryTone::Error => th.error,
                SummaryTone::Plan => th.text,
            };
            let mut spans = vec![Span::styled(text, Style::default().fg(color))];
            spans.extend(self.selection_segment());
            return spans;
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

    /// The gap and the aggregates of the active result's selection, while
    /// the Result panel shows them; empty otherwise.
    fn selection_segment(&self) -> Vec<Span<'static>> {
        if self.vis.bottom != Some(BottomTab::Result) {
            return Vec::new();
        }
        let tab = self.tabs.active();
        match tab.results.active().and_then(|r| r.selection_aggregates()) {
            Some(a) => {
                let mut spans = vec![Span::raw(GAP)];
                spans.extend(self.aggregate_spans(&a));
                spans
            }
            None => Vec::new(),
        }
    }

    /// The selection's aggregates: `Sum 12.50 · Avg 6.25 · Min 5 · Max 7.50
    /// · Count 2`, names dim and figures bright; only the count without
    /// numbers; `≈` before an approximate sum and average; a warning when
    /// only the loaded rows count.
    fn aggregate_spans(&self, a: &Aggregates) -> Vec<Span<'static>> {
        let th = &self.theme;
        let name = Style::default().fg(th.dim);
        let figure = Style::default().fg(th.text).add_modifier(Modifier::BOLD);
        let mut spans = Vec::new();
        let item = |spans: &mut Vec<Span<'static>>, msg: Msg, value: String| {
            if !spans.is_empty() {
                spans.push(Span::styled(" · ", name));
            }
            spans.push(Span::styled(format!("{} ", tr(msg)), name));
            spans.push(Span::styled(value, figure));
        };
        let approx = |v: &str, on: bool| if on { format!("≈{v}") } else { v.to_string() };
        match &a.numbers {
            Some(n) => {
                item(&mut spans, Msg::AggSum, approx(&n.sum, n.approx));
                item(&mut spans, Msg::AggAvg, approx(&n.avg, n.approx));
                item(&mut spans, Msg::AggMin, n.min.clone());
                item(&mut spans, Msg::AggMax, n.max.clone());
                item(&mut spans, Msg::AggCount, n.count.to_string());
            }
            None => item(&mut spans, Msg::AggCount, a.values.to_string()),
        }
        if a.partial {
            spans.push(Span::styled(
                format!(" · {}", tr(Msg::AggPartial)),
                Style::default().fg(th.warning),
            ));
        }
        spans
    }

    /// The agent's open transaction on the active tab, with the keys that
    /// end it; empty when there is none.
    pub fn status_tail(&self) -> Line<'static> {
        let mut spans = Vec::new();
        if let Some(tx) = self.ai_transaction_tail() {
            spans.push(tx);
        }
        if let Some(update) = self.update_tail() {
            if !spans.is_empty() {
                spans.push(Span::raw(GAP));
            }
            spans.push(update);
        }
        Line::from(spans)
    }

    /// The agent's open transaction, if any, with the Commit and Rollback
    /// keys.
    fn ai_transaction_tail(&self) -> Option<Span<'static>> {
        let n = self.ai_transaction()?;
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
        Some(Span::styled(text, Style::default().fg(self.theme.warning)))
    }

    /// The release a background check installed (restart to use it) or
    /// found, until the restart.
    fn update_tail(&self) -> Option<Span<'static>> {
        use crate::update::Outcome;
        let th = &self.theme;
        match self.update.as_ref()? {
            Outcome::Installed { version, .. } => Some(Span::styled(
                trf(Msg::UpdateTailInstalled, &[("v", version)]),
                Style::default().fg(th.ok),
            )),
            Outcome::Available { version, .. } => Some(Span::styled(
                trf(Msg::UpdateTailAvailable, &[("v", version)]),
                Style::default().fg(th.accent),
            )),
            Outcome::UpToDate(_) => None,
        }
    }

    /// Tells what a background update check did: a status-bar message now,
    /// and a mark on the right side until the restart.
    pub(super) fn on_update(&mut self, outcome: crate::update::Outcome) {
        use crate::update::{Outcome, Reason, REPO_URL};
        let msg = match &outcome {
            Outcome::UpToDate(_) => return,
            Outcome::Installed { version, .. } => trf(Msg::UpdateInstalled, &[("v", version)]),
            Outcome::Available { version, reason } => match reason {
                Reason::NotAsked => trf(Msg::UpdateAvailable, &[("v", version)]),
                Reason::Cargo => trf(
                    Msg::UpdateAvailableCargo,
                    &[("v", version), ("url", &REPO_URL)],
                ),
                Reason::ReadOnly(dir) => trf(
                    Msg::UpdateAvailableReadOnly,
                    &[("v", version), ("dir", &dir.display())],
                ),
            },
        };
        self.append_status(msg, MessageLevel::Info);
        self.update = Some(outcome);
    }
}
