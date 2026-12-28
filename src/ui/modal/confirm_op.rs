//! The dialog of a script that waits for a yes: on a production connection,
//! a destructive or administrative MongoDB operation, or one that saves what
//! the transaction holds.
//!
//! It opens by itself, maybe while the user types in the editor, so a
//! reflex must not confirm it: `Enter` does nothing, and `y`, `n` and the
//! buttons count only after a silence, a time on screen with no key at all
//! ([`CONFIRM_OP_GRACE`]). Every key the dialog has no use for starts the
//! silence again, so the rest of a sentence is never an answer. Nor is a `y`
//! held down since before the dialog opened: its repeats arrive as presses,
//! the first one maybe after the silence, so a `y` also needs a longer time
//! since the last `y` pressed anywhere in the app ([`CONFIRM_OP_Y_GRACE`]).
//!
//! What it asks about is shown whole: wrapped at the dialog's width wherever
//! a row ends, and scrolled when the screen is too short for it.
//!
//! The AI agent's question ([`Modal::AiConfirm`] with an [`AgentOp`]) is the
//! same dialog, with its own title, texts and buttons: everything here is
//! for both, which [`Modal::asks_about_op`] tells apart from the others.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;

use super::{centered, AiConfirmKind, Modal, ModalOutcome, ViewLines, CONFIRM_WIDTH, HELP_PAGE};
use crate::db::mongo::barrier::OpClass;
use crate::i18n::{tr, Msg};
use crate::result::{fit, flat_char, text_width};
use crate::ui::theme::Theme;

/// The silence a [`Modal::ConfirmOp`] needs before `y`, `n` and its buttons
/// count: how long no key came, since the dialog shows or since the last key
/// it ignored. Before that they may be keys the user was already typing
/// somewhere else.
pub const CONFIRM_OP_GRACE: Duration = Duration::from_millis(400);

/// How long after the last `y` the app received, wherever it went, a `y`
/// confirms a [`Modal::ConfirmOp`]: one still held down takes up to about a
/// second to send its first repeat.
pub const CONFIRM_OP_Y_GRACE: Duration = Duration::from_secs(1);

/// When a question about an operation takes an answer, and which part of the
/// operation is in view.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpWait {
    /// When its silence ends, if no other key comes; `None` while the
    /// dialog is not on screen.
    answers_from: Option<Instant>,
    /// When the app last received a `y`, in the dialog or anywhere else.
    last_y: Option<Instant>,
    /// First row of the operation shown.
    scroll: usize,
}

/// The question of the AI agent's script that a [`Modal::AiConfirm`] is
/// about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentOp {
    /// The question.
    pub question: u64,
    /// What else the dialog says of the operation.
    pub notes: OpNotes,
    /// When it takes an answer.
    pub wait: OpWait,
}

/// The operation a dialog asks about, whoever wants to run it.
#[derive(Clone, Copy)]
pub(super) struct AskedOp<'a> {
    /// The AI agent does, not the script of a tab.
    agent: bool,
    connection: &'a str,
    detail: &'a str,
    class: OpClass,
    notes: OpNotes,
    scroll: usize,
}

/// What the dialog says of the operation below its class, a line each.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OpNotes {
    /// A transaction was expected there, and the server has none.
    pub no_tx: bool,
    /// Its collection is capped: a new document may remove the oldest ones.
    pub capped: bool,
    /// It runs on a production connection, which the title does not say.
    pub production: bool,
    /// It runs outside the transaction.
    pub leaves_tx: bool,
    /// It commits what the agent, or the person, wrote before it.
    pub saves_earlier: bool,
}

impl OpNotes {
    /// The lines, in the dialog about an operation of the `agent` or of the
    /// person.
    fn messages(self, agent: bool) -> impl Iterator<Item = Msg> {
        let earlier = if agent {
            Msg::AiConfirmSavesEarlier
        } else {
            Msg::MongoConfirmSavesEarlier
        };
        [
            (self.no_tx, Msg::MongoStandaloneNoTx),
            (self.production, Msg::ProductionTitle),
            (self.capped, Msg::MongoConfirmCapped),
            (self.leaves_tx, Msg::MongoConfirmLeavesTx),
            (self.saves_earlier, earlier),
        ]
        .into_iter()
        .filter_map(|(says, msg)| says.then_some(msg))
    }
}

impl Modal {
    /// The dialog about question `question` of tab `tab`, whose script runs
    /// on connection `connection`. It takes no answer until
    /// [`Modal::set_confirm_op_seen`] says it is on screen.
    pub fn confirm_op(
        tab: u64,
        question: u64,
        connection: String,
        detail: String,
        class: OpClass,
        notes: OpNotes,
    ) -> Modal {
        Modal::ConfirmOp {
            tab,
            question,
            connection,
            detail,
            class,
            notes,
            wait: OpWait::default(),
        }
    }

    /// Whether this asks about an operation of a MongoDB script, a tab's or
    /// the AI agent's.
    pub fn asks_about_op(&self) -> bool {
        self.asked_op().is_some()
    }

    /// The operation this asks about, if it does.
    pub(super) fn asked_op(&self) -> Option<AskedOp<'_>> {
        match self {
            Modal::ConfirmOp {
                connection,
                detail,
                class,
                notes,
                wait,
                ..
            } => Some(AskedOp {
                agent: false,
                connection,
                detail,
                class: *class,
                notes: *notes,
                scroll: wait.scroll,
            }),
            Modal::AiConfirm {
                kind: AiConfirmKind::MongoOp { class, .. },
                connection,
                sql,
                op: Some(op),
                ..
            } => Some(AskedOp {
                agent: true,
                connection,
                detail: sql,
                class: *class,
                notes: op.notes,
                scroll: op.wait.scroll,
            }),
            _ => None,
        }
    }

    fn op_wait(&self) -> Option<&OpWait> {
        match self {
            Modal::ConfirmOp { wait, .. } => Some(wait),
            Modal::AiConfirm { op, .. } => op.as_ref().map(|op| &op.wait),
            _ => None,
        }
    }

    fn op_wait_mut(&mut self) -> Option<&mut OpWait> {
        match self {
            Modal::ConfirmOp { wait, .. } => Some(wait),
            Modal::AiConfirm { op, .. } => op.as_mut().map(|op| &mut op.wait),
            _ => None,
        }
    }

    /// Tells a question about an operation whether it is on screen at `now`. Its
    /// silence starts when it comes into view; `y` is when the app last
    /// received a `y`.
    pub fn set_confirm_op_seen(&mut self, seen: bool, now: Instant, y: Option<Instant>) {
        if let Some(wait) = self.op_wait_mut() {
            wait.last_y = y;
            if !seen {
                wait.answers_from = None;
            } else if wait.answers_from.is_none() {
                wait.answers_from = Some(now + CONFIRM_OP_GRACE);
            }
        }
    }

    /// Whether this is a question about an operation that takes no answer from its
    /// letters and buttons at `now`: off screen, or its silence is not over.
    pub fn is_silent(&self, now: Instant) -> bool {
        self.op_wait()
            .is_some_and(|w| w.answers_from.is_none_or(|at| now < at))
    }

    /// Input at `now` that is no answer to a question about an operation: its
    /// silence starts again.
    pub fn restart_silence(&mut self, now: Instant) {
        let from = self.op_wait_mut().and_then(|w| w.answers_from.as_mut());
        if let Some(at) = from {
            *at = now + CONFIRM_OP_GRACE;
        }
    }

    /// A key pressed at `now` in a question about an operation; `None` for
    /// other dialogs.
    pub(super) fn confirm_op_key(&mut self, key: &KeyEvent, now: Instant) -> Option<ModalOutcome> {
        let answers = key.kind == KeyEventKind::Press
            && !key
                .modifiers
                .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            && !self.is_silent(now);
        let OpWait { scroll, last_y, .. } = self.op_wait_mut()?;
        let confirms = answers && last_y.is_none_or(|at| now >= at + CONFIRM_OP_Y_GRACE);
        *scroll = match key.code {
            KeyCode::Esc => return Some(ModalOutcome::OpAnswer(false)),
            KeyCode::Char('y' | 'Y') if confirms => return Some(ModalOutcome::OpAnswer(true)),
            KeyCode::Char('n' | 'N') if answers => return Some(ModalOutcome::OpAnswer(false)),
            KeyCode::Up => scroll.saturating_sub(1),
            KeyCode::Down => scroll.saturating_add(1),
            KeyCode::PageUp => scroll.saturating_sub(HELP_PAGE),
            KeyCode::PageDown => scroll.saturating_add(HELP_PAGE),
            KeyCode::Home => 0,
            KeyCode::End => usize::MAX,
            _ => *scroll,
        };
        self.restart_silence(now);
        Some(ModalOutcome::Stay)
    }

    /// Keeps the scroll of a question about an operation within what a frame of
    /// `area` can show.
    pub fn clamp_confirm_op(&mut self, area: Rect) {
        let max = self.asked_op().map(|op| op.max_scroll(area));
        if let (Some(max), Some(wait)) = (max, self.op_wait_mut()) {
            wait.scroll = wait.scroll.min(max);
        }
    }
}

/// The rows of `detail` in a dialog on `area`. Cut where the row ends, not
/// at words: nothing is dropped, not even a space.
fn detail_rows(area: Rect, detail: &str) -> ViewLines {
    let width = CONFIRM_WIDTH.min(area.width).saturating_sub(4).max(1);
    ViewLines::build(detail, Some(usize::from(width)))
}

/// What the dialog shows, and whether the operation goes on above and
/// below.
pub(super) struct ConfirmOpView {
    pub(super) lines: Vec<Line<'static>>,
    pub(super) up: bool,
    pub(super) down: bool,
}

impl AskedOp<'_> {
    /// The title of the dialog on `area`: what kind of connection it is
    /// about, or that the agent asks, and the connection's name, cut to what
    /// is left of the border.
    pub(super) fn title(self, area: Rect) -> String {
        let kind = tr(if self.agent {
            Msg::AiConfirmTitle
        } else {
            Msg::ProductionTitle
        });
        let name: String = self.connection.chars().filter_map(flat_char).collect();
        // The corners, and a space on each side of the title.
        let width = usize::from(CONFIRM_WIDTH.min(area.width)).saturating_sub(4);
        let left = width.saturating_sub(text_width(kind) + 3);
        let name = fit(&name, u16::try_from(left).unwrap_or(u16::MAX));
        match name.trim() {
            "" => kind.to_owned(),
            name => format!("{kind} · {name}"),
        }
    }

    /// The keys, on the border of a dialog on `area`.
    pub(super) fn hint(self, area: Rect) -> &'static str {
        tr(match (self.agent, self.max_scroll(area) > 0) {
            (false, false) => Msg::MongoConfirmOpHint,
            (false, true) => Msg::MongoConfirmOpScrollHint,
            (true, false) => Msg::AiConfirmOpHint,
            (true, true) => Msg::AiConfirmOpScrollHint,
        })
    }

    /// The rows below the operation, always in view: its class, the notes, a
    /// blank line and the question.
    fn foot_rows(self) -> u16 {
        3 + self.notes.messages(self.agent).map(|_| 1).sum::<u16>()
    }

    /// The rectangle of the dialog in `area`.
    pub(super) fn rect(self, area: Rect) -> Rect {
        let rows = u16::try_from(detail_rows(area, self.detail).len()).unwrap_or(u16::MAX);
        // The borders.
        let height = rows.saturating_add(self.foot_rows() + 2);
        centered(area, CONFIRM_WIDTH, height)
    }

    /// How many rows of the operation a dialog on `area` shows at a time.
    fn shown_rows(self, area: Rect) -> usize {
        let height = self.rect(area).height;
        usize::from(height.saturating_sub(self.foot_rows() + 2).max(1))
    }

    /// Largest useful scroll of the dialog on `area`: 0 when the whole
    /// operation is in view.
    fn max_scroll(self, area: Rect) -> usize {
        detail_rows(area, self.detail)
            .len()
            .saturating_sub(self.shown_rows(area))
    }

    /// The contents of the dialog on `area`.
    pub(super) fn view(self, area: Rect, t: &Theme) -> ConfirmOpView {
        let max = self.max_scroll(area);
        let first = self.scroll.min(max);
        let rows = detail_rows(area, self.detail);
        let text = Style::default().fg(t.text);
        let mut lines: Vec<Line> = (first..rows.len())
            .take(self.shown_rows(area))
            .map(|i| Line::styled(rows.line(i).to_string(), text))
            .collect();
        let warning = Style::default().fg(t.warning);
        lines.push(Line::styled(self.class.localized(), warning));
        let notes = self.notes.messages(self.agent);
        lines.extend(notes.map(|msg| Line::styled(tr(msg), warning)));
        lines.push(Line::default());
        let question = if self.agent {
            Msg::AiConfirmOp
        } else {
            Msg::MongoConfirmOp
        };
        lines.push(Line::styled(
            tr(question),
            text.add_modifier(Modifier::BOLD),
        ));
        ConfirmOpView {
            lines,
            up: first > 0,
            down: first < max,
        }
    }
}
