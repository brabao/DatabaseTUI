//! The AI tab of the bottom dock: a header (provider and model, and the
//! mode with buttons off), the conversation's transcript, a status line
//! and the input line. The keys are app actions (`app::ai`); this module only draws.
//!
//! Every text is looked up in [`AiPanel::locale`], so the widget draws the
//! same in tests whatever the process locale is.

use std::borrow::Cow;

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Widget};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::ai::conversation::{CallItem, CallStatus, Conversation, Item, Status};
use crate::ai::guard::AgentMode;
use crate::config::settings::ProviderKind;
use crate::i18n::{text, textf, Locale, Msg};
use crate::lang::Language;
use crate::result::fit;
use crate::ui::theme::Theme;

/// Why the active tab cannot ask the agent yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiBlocker {
    /// The tab has no connection; `key` opens the picker.
    NoConnection {
        /// The connection picker's key.
        key: String,
    },
    /// `[ai] provider` names no provider entry.
    ConfigInvalid {
        /// The provider named.
        name: String,
    },
    /// No API key for the provider in use; `key` opens the palette.
    NoKey {
        /// The provider.
        provider: ProviderKind,
        /// The palette's key.
        key: String,
    },
    /// The system keyring is still being asked for the key.
    CheckingKey,
    /// The Ollama entry names no model; `Enter` opens the list.
    NoModel,
}

impl AiBlocker {
    /// What to tell the user, in locale `l`.
    pub fn message(&self, l: Locale) -> String {
        match self {
            AiBlocker::NoConnection { key } => textf(l, Msg::AiNoConnection, &[("key", key)]),
            AiBlocker::ConfigInvalid { name } => textf(l, Msg::AiConfigInvalid, &[("name", name)]),
            AiBlocker::NoKey { provider, key } => textf(
                l,
                Msg::AiNoKey,
                &[
                    ("provider", &provider.name()),
                    ("var", &provider.key_var().unwrap_or_default()),
                    ("key", key),
                ],
            ),
            AiBlocker::CheckingKey => text(l, Msg::AiKeyChecking).to_string(),
            AiBlocker::NoModel => text(l, Msg::AiNoModel).to_string(),
        }
    }
}

/// Widget drawing the AI tab.
pub struct AiPanel<'a> {
    /// The active editor tab's conversation, if it has one.
    pub conv: Option<&'a Conversation>,
    /// The provider's label, `provider · model` (or the configured model
    /// before any question).
    pub model: Cow<'a, str>,
    /// Whether the header shows the agent's mode: when no mode button
    /// does (`buttons = false`).
    pub show_mode: bool,
    /// A statement of the agent waits for the user's consent, asked once
    /// this AI tab is focused.
    pub waiting_confirm: bool,
    /// What a call of the agent that did not start waits for, if one does.
    pub before_call: Option<Msg>,
    /// Why a question cannot be asked now, if so.
    pub blocker: Option<AiBlocker>,
    /// The text of the input line.
    pub input: &'a str,
    /// Whether the panel has focus.
    pub focused: bool,
    /// Color theme.
    pub theme: &'a Theme,
    /// Language of the texts.
    pub locale: Locale,
}

/// Rows the header, the status line and the input take.
const CHROME_ROWS: u16 = 3;

/// One drawn transcript line, with the item it belongs to.
struct Row {
    line: Line<'static>,
    item: Option<usize>,
}

impl AiPanel<'_> {
    fn t(&self, m: Msg) -> &'static str {
        text(self.locale, m)
    }

    /// The transcript laid out for `width` columns.
    fn rows(&self, width: u16) -> Vec<Row> {
        let th = self.theme;
        let w = usize::from(width.max(1));
        let mut out = Vec::new();
        let notice = |out: &mut Vec<Row>, msg: String, style: Style| {
            for l in wrap(&msg, w) {
                out.push(Row {
                    line: Line::styled(l, style),
                    item: None,
                });
            }
        };
        let conv = self.conv.filter(|c| !c.items.is_empty());
        if conv.is_none() {
            match &self.blocker {
                Some(b) => notice(
                    &mut out,
                    b.message(self.locale),
                    Style::default().fg(th.warning),
                ),
                None => notice(
                    &mut out,
                    self.t(Msg::AiEmpty).to_string(),
                    Style::default().fg(th.dim),
                ),
            }
            return out;
        }
        let conv = conv.into_iter().flat_map(|c| c.items.iter().enumerate());
        for (i, item) in conv {
            match item {
                Item::User(q) => self.prefixed(
                    &mut out,
                    i,
                    self.t(Msg::AiYou),
                    Style::default().fg(th.accent).add_modifier(Modifier::BOLD),
                    q,
                    w,
                ),
                Item::Text(a) => self.prefixed(
                    &mut out,
                    i,
                    self.t(Msg::AiAgent),
                    Style::default().fg(th.ok).add_modifier(Modifier::BOLD),
                    a,
                    w,
                ),
                Item::Thinking(_) => out.push(Row {
                    line: Line::styled(
                        format!("▸ {}", self.t(Msg::AiThought)),
                        Style::default().fg(th.dim),
                    ),
                    item: Some(i),
                }),
                Item::Call(c) => self.call_rows(&mut out, i, c, width),
                Item::Notice(Msg::AiInterrupted) => out.push(Row {
                    line: Line::styled(self.t(Msg::AiInterrupted), Style::default().fg(th.dim)),
                    item: Some(i),
                }),
                Item::Writes(fates) => notice(
                    &mut out,
                    format!("⚠ {}", fates.for_user(self.locale)),
                    Style::default().fg(th.warning),
                ),
                Item::Notice(m) => notice(
                    &mut out,
                    format!("⚠ {}", self.t(*m)),
                    Style::default().fg(th.warning),
                ),
            }
        }
        if let Some(b) = &self.blocker {
            notice(
                &mut out,
                b.message(self.locale),
                Style::default().fg(th.warning),
            );
        }
        out
    }

    /// `prefix: text`, wrapped with a hanging indent.
    fn prefixed(
        &self,
        out: &mut Vec<Row>,
        i: usize,
        prefix: &str,
        style: Style,
        body: &str,
        w: usize,
    ) {
        let head = format!("{prefix}: ");
        let hw = head.width();
        let body_style = Style::default().fg(self.theme.text);
        for (n, l) in wrap(body, w.saturating_sub(hw).max(1))
            .into_iter()
            .enumerate()
        {
            let lead = if n == 0 {
                Span::styled(head.clone(), style)
            } else {
                Span::raw(" ".repeat(hw))
            };
            out.push(Row {
                line: Line::from(vec![lead, Span::styled(l, body_style)]),
                item: Some(i),
            });
        }
    }

    /// How a call ended, and in which color.
    fn call_tail(&self, c: &CallItem) -> (String, Style) {
        let th = self.theme;
        match &c.status {
            CallStatus::Running => ("…".to_string(), Style::default().fg(th.dim)),
            CallStatus::Ok { rows, elapsed_ms } => {
                let mut parts = Vec::new();
                if let Some(n) = rows {
                    parts.push(textf(self.locale, Msg::AiCallRows, &[("n", n)]));
                }
                parts.push(format!("{elapsed_ms} ms"));
                (parts.join(" · "), Style::default().fg(th.dim))
            }
            CallStatus::Failed(n) => (
                one_line(&n.text(self.locale)),
                Style::default().fg(th.error),
            ),
            CallStatus::Refused(n) => (
                one_line(&n.text(self.locale)),
                Style::default().fg(th.warning),
            ),
        }
    }

    /// A call: one line (`▸ <first line of the SQL> · <tail>`), or, when
    /// expanded, the whole SQL, the tail and the preview sent to the model.
    fn call_rows(&self, out: &mut Vec<Row>, i: usize, c: &CallItem, width: u16) {
        let th = self.theme;
        let w = usize::from(width.max(1));
        let (tail, tail_style) = self.call_tail(c);
        let sql_style = Style::default().fg(th.text);
        if !c.expanded {
            let mut first = c
                .sql_or_name
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .trim()
                .to_string();
            if c.sql_or_name.trim().lines().count() > 1 {
                first.push_str(" …");
            }
            let first = one_line(&first);
            let tail_w = tail.width() + 3;
            // The SQL keeps at least half the line; the tail is cut first.
            let sql_w = (w.saturating_sub(2 + tail_w)).max(w.saturating_sub(2) / 2);
            let sql = if first.width() <= sql_w {
                first
            } else {
                fit(&first, to_u16(sql_w)).trim_end().to_string()
            };
            let left = w.saturating_sub(2 + sql.width() + 3);
            let tail = if tail.width() <= left {
                tail
            } else {
                fit(&tail, to_u16(left)).trim_end().to_string()
            };
            let mut spans = vec![
                Span::styled("▸ ", Style::default().fg(th.accent)),
                Span::styled(sql, sql_style),
            ];
            if !tail.is_empty() {
                spans.push(Span::styled(" · ", Style::default().fg(th.dim)));
                spans.push(Span::styled(tail, tail_style));
            }
            out.push(Row {
                line: Line::from(spans),
                item: Some(i),
            });
            return;
        }
        for (n, l) in wrap(&c.sql_or_name, w.saturating_sub(2).max(1))
            .into_iter()
            .enumerate()
        {
            let lead = if n == 0 { "▾ " } else { "  " };
            out.push(Row {
                line: Line::from(vec![
                    Span::styled(lead, Style::default().fg(th.accent)),
                    Span::styled(l, sql_style),
                ]),
                item: Some(i),
            });
        }
        for l in wrap(&tail, w.saturating_sub(2).max(1)) {
            out.push(Row {
                line: Line::from(vec![Span::raw("  "), Span::styled(l, tail_style)]),
                item: Some(i),
            });
        }
        for l in wrap(&c.preview, w.saturating_sub(2).max(1))
            .into_iter()
            .filter(|_| !c.preview.is_empty())
        {
            out.push(Row {
                line: Line::from(vec![
                    Span::raw("  "),
                    Span::styled(l, Style::default().fg(th.dim)),
                ]),
                item: Some(i),
            });
        }
    }

    /// Largest useful [`Conversation::scroll`] in a panel of `area`.
    pub fn max_scroll(&self, area: Rect) -> u16 {
        let inner = Block::default().borders(Borders::ALL).inner(area);
        let h = inner.height.saturating_sub(CHROME_ROWS);
        to_u16(self.rows(inner.width).len()).saturating_sub(h)
    }

    /// The header: the provider and model, and, when no button shows it,
    /// the mode on the right.
    fn header(&self, width: u16) -> Line<'static> {
        let th = self.theme;
        let w = usize::from(width);
        let mode = self.conv.map_or(AgentMode::ReadOnly, |c| c.mode);
        let (mode_name, mode_color) = match mode {
            AgentMode::ReadOnly => (self.t(Msg::AiModeReadOnly), th.ok),
            AgentMode::Free => (self.t(Msg::AiModeFree), th.warning),
        };
        let mode_label = format!("{}: ", self.t(Msg::AiModeLabel));
        let mode_text = format!("● {mode_name}");
        let right_w = if self.show_mode {
            mode_label.width() + mode_text.width()
        } else {
            0
        };
        let mut left = one_line(&self.model);
        let left_w = w.saturating_sub(right_w + usize::from(self.show_mode));
        if left.width() > left_w {
            left = fit(&left, to_u16(left_w)).trim_end().to_string();
        }
        let mut spans = vec![Span::styled(left.clone(), Style::default().fg(th.text))];
        if self.show_mode {
            let gap = w.saturating_sub(left.width() + right_w);
            spans.push(Span::raw(" ".repeat(gap)));
            spans.push(Span::styled(mode_label, Style::default().fg(th.dim)));
            spans.push(Span::styled(
                mode_text,
                Style::default().fg(mode_color).add_modifier(Modifier::BOLD),
            ));
        }
        Line::from(spans)
    }

    /// The status line: a rule with the state of the question on it, or,
    /// once it is over, the tokens it used (input, output, read from the
    /// cache).
    fn status_line(&self, width: u16) -> Line<'static> {
        let th = self.theme;
        let w = usize::from(width);
        let (msg, color) = match self.conv.map(|c| &c.status) {
            Some(_) if self.waiting_confirm => {
                (self.t(Msg::AiWaitingConfirm).to_string(), th.warning)
            }
            None => (String::new(), th.dim),
            Some(Status::Idle) => match self.conv.map(|c| c.usage) {
                Some(u) if u.input + u.output + u.cache_read > 0 => (
                    textf(
                        self.locale,
                        Msg::AiTokens,
                        &[
                            ("input", &u.input),
                            ("output", &u.output),
                            ("cache", &u.cache_read),
                        ],
                    ),
                    th.dim,
                ),
                _ => (String::new(), th.dim),
            },
            Some(Status::Sending) => (self.t(Msg::AiStatusSending).to_string(), th.accent),
            Some(Status::Thinking) => (self.t(Msg::AiStatusThinking).to_string(), th.accent),
            Some(Status::RunningSql) => {
                let script = self
                    .conv
                    .is_some_and(|c| c.language == Language::MongoShell);
                let running = if script {
                    Msg::AiStatusRunningScript
                } else {
                    Msg::AiStatusRunningSql
                };
                let running = self.before_call.unwrap_or(running);
                (self.t(running).to_string(), th.accent)
            }
            Some(Status::Failed(e)) => (
                textf(self.locale, Msg::AiStatusError, &[("msg", &one_line(e))]),
                th.error,
            ),
        };
        if msg.is_empty() {
            return Line::styled("─".repeat(w), Style::default().fg(th.border));
        }
        let msg = fit(&msg, to_u16(w.saturating_sub(3)))
            .trim_end()
            .to_string();
        let rest = w.saturating_sub(3 + msg.width());
        Line::from(vec![
            Span::styled("─ ", Style::default().fg(th.border)),
            Span::styled(msg, Style::default().fg(color)),
            Span::styled(
                format!(" {}", "─".repeat(rest)),
                Style::default().fg(th.border),
            ),
        ])
    }

    /// The input line: `> ` and the end of the text that fits, with a
    /// cursor mark while typing goes there.
    fn input_line(&self, width: u16) -> Line<'static> {
        let th = self.theme;
        let typing = self.focused && self.conv.is_none_or(|c| c.selected.is_none());
        let cursor = if typing { "▏" } else { "" };
        let room = usize::from(width).saturating_sub(2 + cursor.width());
        let text = one_line(self.input);
        let mut shown: Vec<char> = Vec::new();
        let mut used = 0;
        for c in text.chars().rev() {
            let cw = c.width().unwrap_or(0);
            if used + cw > room {
                break;
            }
            used += cw;
            shown.push(c);
        }
        let shown: String = shown.into_iter().rev().collect();
        Line::from(vec![
            Span::styled("> ", Style::default().fg(th.accent)),
            Span::styled(shown, Style::default().fg(th.text)),
            Span::styled(cursor, Style::default().fg(th.accent)),
        ])
    }
}

impl Widget for AiPanel<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let th = self.theme;
        let border = if self.focused {
            th.border_focused
        } else {
            th.border
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(border));
        let inner = block.inner(area);
        block.render(area, buf);
        if inner.height == 0 || inner.width == 0 {
            return;
        }
        let row = |y: u16| Rect::new(inner.x, y, inner.width, 1);
        let bottom = inner.y + inner.height - 1;
        self.input_line(inner.width).render(row(bottom), buf);
        if inner.height < 2 {
            return;
        }
        self.header(inner.width).render(row(inner.y), buf);
        if inner.height < CHROME_ROWS {
            return;
        }
        self.status_line(inner.width).render(row(bottom - 1), buf);
        let h = inner.height - CHROME_ROWS;
        if h == 0 {
            return;
        }
        let rows = self.rows(inner.width);
        let total = rows.len();
        let h = usize::from(h);
        let max_top = total.saturating_sub(h);
        let scroll = usize::from(self.conv.map_or(0, |c| c.scroll));
        let mut top = max_top.saturating_sub(scroll);
        // A selected call is always in view.
        let selected = self.conv.and_then(|c| c.selected);
        if let Some(sel) = selected {
            let first = rows.iter().position(|r| r.item == Some(sel));
            let last = rows.iter().rposition(|r| r.item == Some(sel));
            if let (Some(first), Some(last)) = (first, last) {
                if last >= top + h {
                    top = (last + 1).saturating_sub(h);
                }
                if first < top {
                    top = first;
                }
            }
        }
        for (n, r) in rows.into_iter().skip(top).take(h).enumerate() {
            let rect = row(inner.y + 1 + to_u16(n));
            let mut line = r.line;
            if selected.is_some() && r.item == selected && self.focused {
                buf.set_style(rect, Style::default().bg(th.selection_bg));
                line = line.patch_style(Style::default().bg(th.selection_bg));
            }
            line.render(rect, buf);
        }
    }
}

/// `n` as a `u16`, saturating.
fn to_u16(n: usize) -> u16 {
    u16::try_from(n).unwrap_or(u16::MAX)
}

/// The text on one line: control characters and line breaks as spaces.
fn one_line(s: &str) -> String {
    s.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

/// Wraps `text` to `width` columns: at spaces where it can, inside a word
/// that does not fit a line, and at every line break. Control characters
/// become spaces; a character wider than the line still gets one.
pub(crate) fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    for para in text.split('\n') {
        let mut line = String::new();
        let mut lw = 0usize;
        // Byte offset and width before the last space of `line`.
        let mut last_space: Option<(usize, usize)> = None;
        for c in para.chars() {
            let c = if c.is_control() { ' ' } else { c };
            let cw = c.width().unwrap_or(0);
            if lw + cw > width && !line.is_empty() {
                if c == ' ' {
                    out.push(std::mem::take(&mut line));
                    lw = 0;
                    last_space = None;
                    continue;
                }
                match last_space {
                    Some((b, before)) if b > 0 => {
                        let rest = line.split_off(b + 1);
                        line.truncate(b);
                        out.push(std::mem::replace(&mut line, rest));
                        lw -= before + 1;
                    }
                    _ => {
                        out.push(std::mem::take(&mut line));
                        lw = 0;
                    }
                }
                last_space = None;
            }
            if c == ' ' {
                last_space = Some((line.len(), lw));
            }
            line.push(c);
            lw += cw;
        }
        out.push(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::conversation::{CallNote, CallStatus};
    use crate::ai::guard::Rejection;
    use crate::ai::types::{ToolCall, Usage};
    use serde_json::json;

    #[test]
    fn wrap_breaks_at_spaces_and_inside_long_words() {
        assert_eq!(wrap("abc def ghi", 7), ["abc def", "ghi"]);
        assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(wrap("a\nb", 10), ["a", "b"]);
        assert_eq!(wrap("", 5), [""]);
        // Wide characters count two columns and are never split.
        assert_eq!(wrap("日本語です", 4), ["日本", "語で", "す"]);
        assert_eq!(wrap("olá mundo", 4), ["olá", "mund", "o"]);
        assert_eq!(wrap("x\ty", 10), ["x y"]);
        for l in wrap("um texto bem longo com várias palavras", 9) {
            assert!(l.width() <= 9, "{l:?}");
        }
    }

    fn screen(panel: AiPanel, w: u16, h: u16) -> String {
        let area = Rect::new(0, 0, w, h);
        let mut buf = Buffer::empty(area);
        panel.render(area, &mut buf);
        (0..h)
            .map(|y| {
                let row: String = (0..w).map(|x| buf[(x, y)].symbol().to_string()).collect();
                format!("{}\n", row.trim_end())
            })
            .collect()
    }

    fn panel<'a>(
        conv: Option<&'a Conversation>,
        blocker: Option<AiBlocker>,
        theme: &'a Theme,
        locale: Locale,
    ) -> AiPanel<'a> {
        AiPanel {
            conv,
            model: "claude-opus-5-5".into(),
            show_mode: true,
            waiting_confirm: false,
            before_call: None,
            blocker,
            input: "e em dezembro?",
            focused: true,
            theme,
            locale,
        }
    }

    /// The answer `content` sent for call `id`.
    fn output(id: &str, content: &str) -> crate::ai::types::ToolOutput {
        crate::ai::types::ToolOutput {
            call_id: id.into(),
            content: content.into(),
            is_error: false,
        }
    }

    /// A conversation with a question, a collapsed call, an expanded one
    /// and the answer.
    fn with_calls() -> Conversation {
        let mut c = Conversation::new();
        c.ask("por que o total de novembro deu 182.340 e não 179.900?".into());
        c.on_delta(crate::ai::types::Delta::Thinking("hm".into()));
        let a = c.on_call(&ToolCall {
            id: "a".into(),
            name: "run_sql".into(),
            input: json!({"sql": "SELECT count(*), count(DISTINCT pedido_id) FROM itens WHERE mes = 11"}),
        });
        c.finish_call(
            a,
            CallStatus::Ok {
                rows: Some(2),
                elapsed_ms: 41,
            },
            &output("a", ""),
        );
        let b = c.on_call(&ToolCall {
            id: "b".into(),
            name: "run_sql".into(),
            input: json!({"sql": "SELECT pedido_id, count(*)\nFROM itens\nGROUP BY pedido_id\nHAVING count(*) > 1"}),
        });
        c.finish_call(
            b,
            CallStatus::Ok {
                rows: Some(3),
                elapsed_ms: 88,
            },
            &output("b", "pedido_id\tcount\n1043\t2\n1077\t2\n1102\t2"),
        );
        if let Some(Item::Call(x)) = c.items.get_mut(b) {
            x.expanded = true;
        }
        let d = c.on_call(&ToolCall {
            id: "d".into(),
            name: "run_sql".into(),
            input: json!({"sql": "DELETE FROM itens WHERE pedido_id = 1043"}),
        });
        let refused = CallNote::Rejected(Rejection::NotReadOnly, Language::GENERIC);
        let out = output("d", &refused.for_model());
        c.finish_call(d, CallStatus::Refused(refused), &out);
        let e = c.on_call(&ToolCall {
            id: "e".into(),
            name: "describe_table".into(),
            input: json!({"schema": "loja", "table": "itens_x"}),
        });
        let missing = CallNote::NoTable {
            schema: "loja".into(),
            table: "itens_x".into(),
        };
        let out = output("e", &missing.for_model());
        c.finish_call(e, CallStatus::Failed(missing), &out);
        c.items.push(Item::Text(
            "Três pedidos têm itens duplicados (ids 1043, 1077, 1102). O JOIN com `itens` \
             conta cada um duas vezes: diferença de 2.440."
                .into(),
        ));
        c.on_finished(
            crate::ai::types::StopReason::EndTurn,
            Usage {
                input: 5210,
                output: 380,
                cache_read: 4096,
                cache_write: 0,
            },
        );
        c.selected = Some(b);
        c
    }

    fn failed() -> Conversation {
        let mut c = Conversation::new();
        c.ask("quantos clientes?".into());
        c.on_delta(crate::ai::types::Delta::Text("Vou contar os".into()));
        c.on_failed(
            "Erro de rede ao falar com o provedor: connection reset".into(),
            Usage::default(),
        );
        c
    }

    fn snapshots(locale: Locale, tag: &str) {
        let theme = Theme::default();
        let conv = with_calls();
        let fail = failed();
        for (w, h) in [(80, 24), (120, 40)] {
            let no_conn = AiBlocker::NoConnection { key: "F6".into() };
            insta::assert_snapshot!(
                format!("no_connection_{tag}_{w}x{h}"),
                screen(panel(None, Some(no_conn), &theme, locale), w, h)
            );
            insta::assert_snapshot!(
                format!("calls_{tag}_{w}x{h}"),
                screen(panel(Some(&conv), None, &theme, locale), w, h)
            );
            insta::assert_snapshot!(
                format!("error_{tag}_{w}x{h}"),
                screen(panel(Some(&fail), None, &theme, locale), w, h)
            );
        }
    }

    #[test]
    fn panel_snapshots_en() {
        snapshots(Locale::En, "en");
    }

    #[test]
    fn panel_snapshots_pt() {
        snapshots(Locale::PtBr, "pt");
    }

    #[test]
    fn free_mode_uses_the_warning_color() {
        let theme = Theme::default();
        let mut c = Conversation::new();
        c.toggle_mode();
        let area = Rect::new(0, 0, 60, 6);
        let mut buf = Buffer::empty(area);
        panel(Some(&c), None, &theme, Locale::En).render(area, &mut buf);
        let row: String = (0..60).map(|x| buf[(x, 1)].symbol().to_string()).collect();
        let dot = row.find('●').unwrap();
        let col = row[..dot].chars().count() as u16;
        assert_eq!(buf[(col, 1)].fg, theme.warning);
        assert!(row.contains("Free"));
    }

    /// The header row (row 1, inside the border), trimmed.
    fn header_row(p: AiPanel, w: u16) -> String {
        screen(p, w, 4)
            .lines()
            .nth(1)
            .unwrap()
            .trim_matches(|c: char| c == '│' || c.is_whitespace())
            .to_string()
    }

    #[test]
    fn ai_header_shows_only_provider_and_model() {
        let theme = Theme::default();
        let mut c = Conversation::new();
        c.toggle_mode();
        let mut p = panel(Some(&c), None, &theme, Locale::En);
        p.model = "Anthropic · claude-opus-5-5".into();
        p.show_mode = false;
        assert_eq!(header_row(p, 100), "Anthropic · claude-opus-5-5");
    }

    #[test]
    fn ai_header_keeps_the_mode_without_its_button() {
        let theme = Theme::default();
        let mut c = Conversation::new();
        c.toggle_mode();
        for (locale, want) in [
            (Locale::En, "mode: ● Free"),
            (Locale::PtBr, "modo: ● Livre"),
        ] {
            let mut p = panel(Some(&c), None, &theme, locale);
            p.model = "Anthropic · claude-opus-5-5".into();
            let h = header_row(p, 100);
            assert!(h.starts_with("Anthropic · claude-opus-5-5 "), "{h}");
            assert!(h.ends_with(want), "{h}");
            // The connection and the agent's transaction are elsewhere.
            assert!(!h.contains("vendas_prod"), "{h}");
        }
    }

    #[test]
    fn tiny_panels_never_panic() {
        let theme = Theme::default();
        let conv = with_calls();
        for w in 0..12 {
            for h in 0..7 {
                let area = Rect::new(0, 0, w, h);
                let mut buf = Buffer::empty(area);
                panel(Some(&conv), None, &theme, Locale::En).render(area, &mut buf);
            }
        }
    }

    #[test]
    fn scroll_shows_earlier_lines_and_is_bounded() {
        let theme = Theme::default();
        let mut c = with_calls();
        c.selected = None;
        let area = Rect::new(0, 0, 60, 8);
        let max = panel(Some(&c), None, &theme, Locale::En).max_scroll(area);
        assert!(max > 0);
        c.scroll = max;
        let top = screen(panel(Some(&c), None, &theme, Locale::En), 60, 8);
        assert!(top.contains("you: por que"), "{top}");
    }
}
