//! The state of one AI conversation: what the AI tab shows (the
//! transcript's [`Item`]s) and what the model is sent (the append-only
//! [`Turn`]s), updated from the agent's events.
//!
//! The transcript and the history differ on purpose: a reply cut by a
//! failure or a cancel stays in the transcript (marked
//! [`Msg::AiInterrupted`]) but never enters the history.

use crate::ai::guard::{AgentMode, Rejection};
use crate::ai::prompt::mode_message;
use crate::ai::tools::{parse, ToolInput};
use crate::ai::types::{AssistantTurn, Delta, StopReason, ToolCall, ToolOutput, Turn, Usage};
use crate::i18n::{text, textf, Locale, Msg};
use crate::lang::Language;

/// What a cancelled tool call answers the model.
pub const CANCELLED_BY_USER: &str = "cancelled by the user";

/// What the model is told when the transaction of its Free-mode session
/// ended without the user's commit or rollback (the session was lost, or
/// the server rolled it back).
pub const TX_ROLLED_BACK: &str = "The open transaction was rolled back: every change you made \
                                  in it is undone. Nothing of it was committed.";

/// What became of what a MongoDB script wrote in a transaction after the last
/// commit it caused ([`tx_saved`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterSaved {
    /// It wrote nothing more there.
    Nothing,
    /// It waits for the user, in the open transaction.
    Open,
    /// It was rolled back.
    RolledBack,
    /// Its own commit got no answer.
    Unknown,
}

/// What the model is told when operations the user allowed, which a MongoDB
/// transaction does not take, committed what came before them: the last one
/// is a call of `method` (`again`: not the only one). What came `after` it is
/// told apart, since it may have ended otherwise.
pub fn tx_saved(method: &str, again: bool, after: AfterSaved) -> String {
    let last = if again { "the last " } else { "" };
    let after = match after {
        AfterSaved::Nothing => "",
        AfterSaved::Open => {
            " What you wrote after it is in the open transaction, which the user has not \
             confirmed yet: it is still open."
        }
        AfterSaved::RolledBack => {
            " What you wrote after it was rolled back: nothing of that part was saved."
        }
        AfterSaved::Unknown => {
            " But nobody knows whether what you wrote after it was saved: that commit may have \
             been applied. Check the data before you write that part again."
        }
    };
    format!(
        "Everything you wrote before {last}{method} is saved: running that operation, which the \
         user allowed, committed it, and it can no longer be rolled back.{after}"
    )
}

/// Why what came after it was rolled back, when the server ended that
/// transaction by itself.
pub const TX_PART_EXPIRED: &str = "The server ended that transaction by itself (60 s limit by \
                                   default).";

/// What the model is told when the user commits its MongoDB transaction.
pub const TX_USER_COMMITTED: &str = "The user committed the open transaction: everything you \
                                     wrote in it is saved, even if your last statement failed \
                                     after writing. Do not write it again.";

/// What the model is told when the user rolls its MongoDB transaction back.
pub const TX_USER_ROLLED_BACK: &str = "The user rolled back the open transaction: nothing you \
                                       wrote in it was saved.";

/// What the model is told when the user's commit of its MongoDB transaction
/// is refused.
pub const TX_COMMIT_REFUSED: &str = "The user tried to commit the open transaction and it could \
                                     not be committed: every change you made in it is undone.";

/// What the model is told when the user's commit of its MongoDB transaction
/// could not be sent.
pub const TX_COMMIT_NOT_SENT: &str = "The user tried to commit the open transaction, but the \
                                      server is not answering: it is still open, with what you \
                                      wrote in it, and the user may try again.";

/// What the model is told when nobody knows whether that commit, or the
/// user's, took effect.
pub const TX_MAYBE_SAVED: &str = "The open transaction is over, and nobody knows whether what you \
                                  wrote in it was saved: the commit may have been applied. \
                                  Check the data before you write it again.";

/// One entry of the transcript.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    /// A question of the user.
    User(String),
    /// The model's (summarized) reasoning, shown collapsed.
    Thinking(String),
    /// Text of the model's answer.
    Text(String),
    /// A tool call of the model.
    Call(CallItem),
    /// A note of the app (a refusal, an interruption, ...).
    Notice(Msg),
}

/// A tool call as the transcript shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallItem {
    /// The SQL of a `run_sql` call, else the tool's name and arguments.
    pub sql_or_name: String,
    /// Whether [`CallItem::sql_or_name`] is SQL (it can be copied and
    /// opened in a console).
    pub is_sql: bool,
    /// How the call went.
    pub status: CallStatus,
    /// The result sent to the model, shown when expanded.
    pub preview: String,
    /// Whether the transcript shows it whole.
    pub expanded: bool,
}

/// How a tool call went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallStatus {
    /// Still running.
    Running,
    /// Done.
    Ok {
        /// Rows returned, for a query.
        rows: Option<u64>,
        /// How long it took.
        elapsed_ms: u64,
    },
    /// Failed, with why.
    Failed(CallNote),
    /// Not run (the mode or the guard refused it, the user declined it),
    /// with why.
    Refused(CallNote),
}

/// Why a call failed or did not run. The transcript shows it in the UI's
/// language ([`CallNote::text`]); the model gets English
/// ([`CallNote::for_model`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallNote {
    /// The guard refused the statement, on a connection that speaks this
    /// language.
    Rejected(Rejection, Language),
    /// The user declined the statement.
    Declined,
    /// The user declined an operation of a MongoDB script, which stopped
    /// there.
    OpDeclined {
        /// The operation, e.g. `db.c.drop`.
        op: String,
        /// Whether the agent's transaction is open, as it was before; `None`
        /// when the user ended it meanwhile, which another note tells.
        tx_open: Option<bool>,
    },
    /// The Free mode does not exist on a standalone MongoDB server.
    Standalone,
    /// The user cancelled the question.
    Cancelled,
    /// The statement ran past `query_timeout`; `detail`: why it could not
    /// be cancelled either, if so (localized).
    Timeout {
        /// The limit, in seconds.
        secs: u64,
        /// What failed after it (localized), if anything.
        detail: Option<String>,
    },
    /// Loading the structure ran past `query_timeout`.
    StructureTimeout {
        /// The limit, in seconds.
        secs: u64,
    },
    /// No such schema.
    NoSchema(String),
    /// No such table.
    NoTable {
        /// Its schema.
        schema: String,
        /// The table.
        table: String,
    },
    /// The editor tab has no connection.
    NoConnection,
    /// No database session could be opened.
    NoSession,
    /// The connection was edited or deleted meanwhile.
    ConnectionChanged,
    /// The model's call could not be read; the model gets the reason.
    BadCall(String),
    /// A database error, already localized (or the worker's own words).
    Db(String),
}

impl CallNote {
    /// What the model is told.
    pub fn for_model(&self) -> String {
        match self {
            CallNote::Rejected(r, lang) => r.message(*lang).to_string(),
            CallNote::Declined => "the user declined".to_string(),
            CallNote::OpDeclined { op, tx_open } => {
                let said =
                    format!("the user declined {op}: it did not run and the script stopped there");
                match tx_open {
                    Some(true) => format!(
                        "{said}. The transaction is still open with everything written in it \
                         so far, waiting for the user"
                    ),
                    Some(false) => format!(
                        "{said}. No transaction is open: what the script had written in one \
                         of its own before that was undone"
                    ),
                    None => said,
                }
            }
            CallNote::Standalone => "this MongoDB server is standalone: it has no transactions, \
                                     so nothing you write could wait for the user to confirm it. \
                                     Nothing ran. Free mode does not work here: ask the user to \
                                     switch back to Read-only mode"
                .to_string(),
            CallNote::Cancelled => CANCELLED_BY_USER.to_string(),
            CallNote::Timeout { secs, detail } => {
                let t = format!("query timed out after {secs} s");
                match detail {
                    Some(d) => format!("{t} ({d})"),
                    None => t,
                }
            }
            CallNote::StructureTimeout { secs } => {
                format!("loading the structure timed out after {secs} s")
            }
            CallNote::NoSchema(s) => format!("no schema {s}"),
            CallNote::NoTable { schema, table } => format!("no table {schema}.{table}"),
            CallNote::NoConnection => "the editor tab has no connection".to_string(),
            CallNote::NoSession => "no database session".to_string(),
            CallNote::ConnectionChanged => "the connection was changed".to_string(),
            CallNote::BadCall(m) | CallNote::Db(m) => m.clone(),
        }
    }

    /// What the transcript (and the history) shows, in locale `l`.
    pub fn text(&self, l: Locale) -> String {
        match self {
            CallNote::Rejected(r, _) => text(l, rejection_msg(*r)).to_string(),
            CallNote::Declined => text(l, Msg::AiCallDeclined).to_string(),
            CallNote::OpDeclined { op, .. } => textf(l, Msg::MongoOpDeclined, &[("op", op)]),
            CallNote::Standalone => text(l, Msg::AiMongoStandalone).to_string(),
            CallNote::Cancelled => text(l, Msg::AiCallCancelled).to_string(),
            CallNote::Timeout { secs, detail } => {
                let t = textf(l, Msg::AiCallTimeout, &[("secs", secs)]);
                match detail {
                    Some(d) => format!("{t} ({d})"),
                    None => t,
                }
            }
            CallNote::StructureTimeout { secs } => {
                textf(l, Msg::AiCallStructureTimeout, &[("secs", secs)])
            }
            CallNote::NoSchema(s) => textf(l, Msg::AiCallNoSchema, &[("name", s)]),
            CallNote::NoTable { schema, table } => textf(
                l,
                Msg::AiCallNoTable,
                &[("name", &format!("{schema}.{table}"))],
            ),
            CallNote::NoConnection => text(l, Msg::AiCallNoConnection).to_string(),
            CallNote::NoSession => text(l, Msg::AiCallNoSession).to_string(),
            CallNote::ConnectionChanged => text(l, Msg::AiCallConnectionChanged).to_string(),
            CallNote::BadCall(_) => text(l, Msg::AiCallBadCall).to_string(),
            CallNote::Db(m) => m.clone(),
        }
    }
}

/// The transcript's words for a refusal of the guard.
fn rejection_msg(r: Rejection) -> Msg {
    match r {
        Rejection::Empty => Msg::AiRejectEmpty,
        Rejection::Several => Msg::AiRejectSeveral,
        Rejection::NotReadOnly => Msg::AiRejectNotReadOnly,
        Rejection::IntoOutfile => Msg::AiRejectIntoOutfile,
        Rejection::ExecutableComment => Msg::AiRejectExecutableComment,
        Rejection::TxControl => Msg::AiRejectTxControl,
        Rejection::OutsideTransaction => Msg::AiRejectOutsideTransaction,
        Rejection::SessionSetting => Msg::AiRejectSessionSetting,
    }
}

/// What the conversation is doing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Waiting for a question.
    Idle,
    /// The question was sent; nothing came back yet.
    Sending,
    /// The model is answering (reasoning or writing).
    Thinking,
    /// A tool call is running.
    RunningSql,
    /// The last question failed, with the localized error.
    Failed(String),
}

/// One conversation (one per editor tab).
#[derive(Debug, Clone, PartialEq)]
pub struct Conversation {
    /// The transcript.
    pub items: Vec<Item>,
    /// The history sent to the model (append-only, see the module docs).
    pub turns: Vec<Turn>,
    /// The language its connection speaks.
    pub language: Language,
    /// What it is doing.
    pub status: Status,
    /// The agent's mode.
    pub mode: AgentMode,
    /// The mode changed since the model last heard of it: the next
    /// question carries a [`mode_message`].
    pub mode_changed: bool,
    /// A note for the model sent with the next question (after the mode
    /// note, in the same system turn).
    pub note: Option<String>,
    /// Tokens of the last question.
    pub usage: Usage,
    /// The selected transcript item (a call), if any.
    pub selected: Option<usize>,
    /// Lines scrolled up from the end of the transcript.
    pub scroll: u16,
    /// The text item the current reply streams into.
    step_text: Option<usize>,
    /// The thinking item the current reply streams into.
    step_thinking: Option<usize>,
    /// What the last question's system turn carried (a mode note, the
    /// note), given back if the model never answers it.
    sent_system: Option<(bool, Option<String>)>,
    /// The answers already sent for calls of the last assistant message,
    /// until they enter the history: a cancel sends them as they were.
    answered: Vec<ToolOutput>,
}

impl Default for Conversation {
    fn default() -> Self {
        Conversation::new()
    }
}

impl Conversation {
    /// An empty conversation in Read-only mode, about a connection that
    /// speaks SQL (see [`Conversation::language`]).
    pub fn new() -> Conversation {
        Conversation {
            items: Vec::new(),
            turns: Vec::new(),
            language: Language::GENERIC,
            status: Status::Idle,
            mode: AgentMode::ReadOnly,
            mode_changed: false,
            note: None,
            usage: Usage::default(),
            selected: None,
            scroll: 0,
            step_text: None,
            step_thinking: None,
            sent_system: None,
            answered: Vec::new(),
        }
    }

    /// Starts a question: the transcript and the history get it (and a
    /// system turn right after it with the mode note, when the mode
    /// changed, and the [`Conversation::note`]; the system prompt already
    /// describes Read-only mode for a first question).
    pub fn ask(&mut self, question: String) {
        self.items.push(Item::User(question.clone()));
        self.turns.push(Turn::User(question));
        let mut parts = Vec::new();
        let mut sent_mode = false;
        if self.mode_changed {
            let first = !self.turns.iter().any(|t| matches!(t, Turn::Assistant(_)));
            if !(first && self.mode == AgentMode::ReadOnly) {
                parts.push(mode_message(self.mode, self.language));
                sent_mode = true;
            }
            self.mode_changed = false;
        }
        let note = self.note.take();
        parts.extend(note.clone());
        self.sent_system = None;
        if !parts.is_empty() {
            self.turns.push(Turn::System(parts.join("\n\n")));
            self.sent_system = Some((sent_mode, note));
        }
        self.status = Status::Sending;
        self.usage = Usage::default();
        self.selected = None;
        self.scroll = 0;
        self.end_step();
    }

    /// Switches between Read-only and Free mode; the model hears of it
    /// with the next question.
    pub fn toggle_mode(&mut self) {
        self.mode = match self.mode {
            AgentMode::ReadOnly => AgentMode::Free,
            AgentMode::Free => AgentMode::ReadOnly,
        };
        self.mode_changed = true;
    }

    /// A streamed fragment of the reply.
    pub fn on_delta(&mut self, d: Delta) {
        self.status = Status::Thinking;
        match d {
            Delta::Text(t) => match self.step_text {
                Some(i) => {
                    if let Some(Item::Text(s)) = self.items.get_mut(i) {
                        s.push_str(&t);
                    }
                }
                None => {
                    self.items.push(Item::Text(t));
                    self.step_text = Some(self.items.len() - 1);
                }
            },
            Delta::Thinking(t) => match self.step_thinking {
                Some(i) => {
                    if let Some(Item::Thinking(s)) = self.items.get_mut(i) {
                        s.push_str(&t);
                    }
                }
                None => {
                    self.items.push(Item::Thinking(t));
                    self.step_thinking = Some(self.items.len() - 1);
                }
            },
        }
    }

    /// A complete assistant message: it enters the history, and its text
    /// and reasoning replace what was streamed (or appear, if nothing was).
    pub fn on_assistant(&mut self, turn: AssistantTurn) {
        match self.step_thinking {
            Some(i) => self.items[i] = Item::Thinking(turn.thinking.clone()),
            None if !turn.thinking.is_empty() => {
                self.items.push(Item::Thinking(turn.thinking.clone()))
            }
            None => {}
        }
        match self.step_text {
            Some(i) => self.items[i] = Item::Text(turn.text.clone()),
            None if !turn.text.is_empty() => self.items.push(Item::Text(turn.text.clone())),
            None => {}
        }
        self.end_step();
        self.status = Status::Thinking;
        self.answered.clear();
        self.turns.push(Turn::Assistant(turn));
    }

    /// A tool call of the model: a new transcript item, whose index is
    /// returned (to update it once the call is over).
    pub fn on_call(&mut self, call: &ToolCall) -> usize {
        let (sql_or_name, is_sql) = call_text(call, self.language);
        self.items.push(Item::Call(CallItem {
            sql_or_name,
            is_sql,
            status: CallStatus::Running,
            preview: String::new(),
            expanded: false,
        }));
        self.status = Status::RunningSql;
        self.items.len() - 1
    }

    /// Sets how the call at transcript index `i` went, and the answer
    /// `output` sent to the model (shown when the call is expanded).
    pub fn finish_call(&mut self, i: usize, status: CallStatus, output: &ToolOutput) {
        if let Some(Item::Call(c)) = self.items.get_mut(i) {
            c.status = status;
            c.preview = output.content.clone();
        }
        self.answered.retain(|o| o.call_id != output.call_id);
        self.answered.push(output.clone());
    }

    /// The results of the last assistant message's calls: they enter the
    /// history; the model is asked again.
    pub fn on_results(&mut self, outputs: Vec<ToolOutput>) {
        self.answered.clear();
        self.turns.push(Turn::ToolResults(outputs));
        self.status = Status::Sending;
    }

    /// The question was answered.
    pub fn on_finished(&mut self, stop: StopReason, usage: Usage) {
        self.usage = usage;
        self.status = Status::Idle;
        match stop {
            StopReason::Refusal => self.items.push(Item::Notice(Msg::AiRefused)),
            StopReason::MaxTokens => self.items.push(Item::Notice(Msg::AiMaxTokens)),
            _ => {}
        }
    }

    /// The step limit stopped the question.
    pub fn on_step_limit(&mut self, usage: Usage) {
        self.usage = usage;
        self.status = Status::Idle;
        self.items.push(Item::Notice(Msg::AiStepLimit));
    }

    /// The provider failed (`error` is already localized): what was
    /// streamed of the reply stays in the transcript, marked, and out of
    /// the history.
    pub fn on_failed(&mut self, error: String, usage: Usage) {
        self.usage = usage;
        self.interrupt();
        self.status = Status::Failed(error);
    }

    /// The user cancelled the question: the calls of the last step get
    /// the answers already sent for them, and those left without one are
    /// answered as cancelled, so the history stays valid (and true: a
    /// write that ran is not reported as not run).
    pub fn cancel(&mut self) {
        let answered = std::mem::take(&mut self.answered);
        if let Some(Turn::Assistant(a)) = self.turns.last() {
            if !a.calls.is_empty() {
                let outputs = a
                    .calls
                    .iter()
                    .map(|c| {
                        answered
                            .iter()
                            .find(|o| o.call_id == c.id)
                            .cloned()
                            .unwrap_or_else(|| ToolOutput {
                                call_id: c.id.clone(),
                                content: CANCELLED_BY_USER.to_string(),
                                is_error: true,
                            })
                    })
                    .collect();
                self.turns.push(Turn::ToolResults(outputs));
            }
        }
        for item in &mut self.items {
            if let Item::Call(c) = item {
                if c.status == CallStatus::Running {
                    c.status = CallStatus::Failed(CallNote::Cancelled);
                }
            }
        }
        self.interrupt();
        self.status = Status::Idle;
    }

    /// Ends a question that did not finish: a reply streamed in part is
    /// marked, and a system turn (mode note, note) the model never
    /// answered is taken back (it must follow a user turn and precede an
    /// assistant one, so it is sent again after the next question).
    fn interrupt(&mut self) {
        if self.step_text.is_some() || self.step_thinking.is_some() {
            self.items.push(Item::Notice(Msg::AiInterrupted));
        }
        if matches!(self.turns.last(), Some(Turn::System(_))) {
            self.turns.pop();
            if let Some((mode, note)) = self.sent_system.take() {
                self.mode_changed |= mode;
                if note.is_some() {
                    self.note = note;
                }
            }
        }
        self.end_step();
    }

    fn end_step(&mut self) {
        self.step_text = None;
        self.step_thinking = None;
    }

    /// Whether a question is in flight.
    pub fn busy(&self) -> bool {
        !matches!(self.status, Status::Idle | Status::Failed(_))
    }

    /// Indexes of the items that can be selected (the calls).
    pub fn selectable(&self) -> Vec<usize> {
        self.items
            .iter()
            .enumerate()
            .filter(|(_, i)| matches!(i, Item::Call(_)))
            .map(|(n, _)| n)
            .collect()
    }

    /// Moves the selection to the previous (`up`) or next call; from no
    /// selection, `up` selects the last call. Moving down past the last
    /// call leaves the selection. `false` when there is no call at all.
    pub fn move_selection(&mut self, up: bool) -> bool {
        let calls = self.selectable();
        let Some(&last) = calls.last() else {
            return false;
        };
        self.selected = match self.selected {
            None if up => Some(last),
            None => None,
            Some(cur) if up => calls
                .iter()
                .rev()
                .find(|&&i| i < cur)
                .copied()
                .or(Some(cur)),
            Some(cur) => calls.iter().find(|&&i| i > cur).copied(),
        };
        true
    }

    /// The selected call, if any.
    pub fn selected_call(&self) -> Option<&CallItem> {
        match self.items.get(self.selected?) {
            Some(Item::Call(c)) => Some(c),
            _ => None,
        }
    }

    /// Expands or collapses the selected call.
    pub fn toggle_selected(&mut self) {
        if let Some(Item::Call(c)) = self.selected.and_then(|i| self.items.get_mut(i)) {
            c.expanded = !c.expanded;
        }
    }
}

/// The transcript text of a call on a connection that speaks `lang`: the
/// statement of `run_sql` (or `run_query`), else the tool's name with its
/// arguments.
fn call_text(call: &ToolCall, lang: Language) -> (String, bool) {
    if lang == Language::MongoShell {
        if let Ok(ToolInput::RunSql { sql }) = parse(call, lang) {
            return (sql, true);
        }
    }
    if call.name == crate::ai::tools::RUN_SQL {
        if let Some(sql) = call.input.get("sql").and_then(|v| v.as_str()) {
            return (sql.to_string(), true);
        }
    }
    let args = match call.input.as_object() {
        Some(o) if o.is_empty() => String::new(),
        Some(o) => o
            .values()
            .map(|v| match v.as_str() {
                Some(s) => s.to_string(),
                None => v.to_string(),
            })
            .collect::<Vec<_>>()
            .join(", "),
        None => call.input.to_string(),
    };
    if args.is_empty() {
        (call.name.clone(), false)
    } else {
        (format!("{}({args})", call.name), false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::testing::{call, text};
    use serde_json::json;

    fn kinds(c: &Conversation) -> Vec<&'static str> {
        c.turns
            .iter()
            .map(|t| match t {
                Turn::User(_) => "user",
                Turn::Assistant(_) => "assistant",
                Turn::ToolResults(_) => "results",
                Turn::System(_) => "system",
            })
            .collect()
    }

    #[test]
    fn streamed_text_is_replaced_by_the_final_message() {
        let mut c = Conversation::new();
        c.ask("q".into());
        assert_eq!(c.status, Status::Sending);
        c.on_delta(Delta::Thinking("hm".into()));
        c.on_delta(Delta::Text("O".into()));
        c.on_delta(Delta::Text("i".into()));
        assert_eq!(c.items[2], Item::Text("Oi".into()));
        let mut t = text("Oi!").turn;
        t.thinking = "hmm".into();
        c.on_assistant(t);
        assert_eq!(
            c.items,
            vec![
                Item::User("q".into()),
                Item::Thinking("hmm".into()),
                Item::Text("Oi!".into())
            ]
        );
        c.on_finished(StopReason::EndTurn, Usage::default());
        assert_eq!(kinds(&c), ["user", "assistant"]);
        assert!(!c.busy());
    }

    #[test]
    fn a_reply_without_deltas_still_shows() {
        let mut c = Conversation::new();
        c.ask("q".into());
        c.on_assistant(text("direto").turn);
        assert_eq!(c.items[1], Item::Text("direto".into()));
    }

    #[test]
    fn mode_note_follows_the_question_and_is_taken_back_on_failure() {
        let mut c = Conversation::new();
        c.toggle_mode();
        c.ask("q1".into());
        assert_eq!(kinds(&c), ["user", "system"]);
        c.on_failed("x".into(), Usage::default());
        assert_eq!(kinds(&c), ["user"]);
        assert!(c.mode_changed);
        c.ask("q2".into());
        assert_eq!(kinds(&c), ["user", "user", "system"]);
        c.on_assistant(text("ok").turn);
        c.on_finished(StopReason::EndTurn, Usage::default());
        assert_eq!(kinds(&c), ["user", "user", "system", "assistant"]);
    }

    #[test]
    fn a_note_goes_with_the_next_question_and_comes_back_on_failure() {
        let mut c = Conversation::new();
        c.ask("q0".into());
        c.on_assistant(text("ok").turn);
        c.on_finished(StopReason::EndTurn, Usage::default());
        c.toggle_mode();
        c.note = Some("rolled back".into());
        c.ask("q1".into());
        let both = format!(
            "{}\n\nrolled back",
            mode_message(AgentMode::Free, Language::GENERIC)
        );
        assert_eq!(c.turns.last(), Some(&Turn::System(both.clone())));
        assert!(c.note.is_none());
        c.on_failed("x".into(), Usage::default());
        assert_eq!(kinds(&c), ["user", "assistant", "user"]);
        assert!(c.mode_changed);
        assert_eq!(c.note.as_deref(), Some("rolled back"));
        c.ask("q2".into());
        assert_eq!(c.turns.last(), Some(&Turn::System(both)));
        // A note alone does not bring a mode note back.
        c.on_failed("x".into(), Usage::default());
        c.mode_changed = false;
        c.ask("q3".into());
        assert_eq!(c.turns.last(), Some(&Turn::System("rolled back".into())));
        c.on_failed("x".into(), Usage::default());
        assert!(!c.mode_changed);
    }

    #[test]
    fn back_to_read_only_before_the_first_answer_needs_no_note() {
        let mut c = Conversation::new();
        c.toggle_mode();
        c.toggle_mode();
        c.ask("q".into());
        assert_eq!(kinds(&c), ["user"]);
    }

    #[test]
    fn cancel_answers_pending_calls_and_marks_partial_text() {
        let mut c = Conversation::new();
        c.ask("q".into());
        c.on_assistant(call("c1", "run_sql", json!({"sql": "select 1"})).turn);
        let i = c.on_call(&ToolCall {
            id: "c1".into(),
            name: "run_sql".into(),
            input: json!({"sql": "select 1"}),
        });
        assert_eq!(c.status, Status::RunningSql);
        c.cancel();
        let Some(Turn::ToolResults(o)) = c.turns.last() else {
            panic!("{:?}", c.turns);
        };
        assert_eq!(o[0].content, CANCELLED_BY_USER);
        assert!(o[0].is_error);
        assert!(
            matches!(&c.items[i], Item::Call(x) if x.status == CallStatus::Failed(CallNote::Cancelled))
        );

        let mut c = Conversation::new();
        c.ask("q".into());
        c.on_delta(Delta::Text("meio".into()));
        c.cancel();
        assert_eq!(kinds(&c), ["user"]);
        assert_eq!(c.items.last(), Some(&Item::Notice(Msg::AiInterrupted)));
    }

    /// A cancel after some calls of the step were answered sends those
    /// answers, not "cancelled": in Free mode a write that ran is not
    /// reported as not run (the model could repeat it).
    #[test]
    fn cancel_keeps_the_answers_already_sent() {
        let calls = [
            ToolCall {
                id: "c1".into(),
                name: "run_sql".into(),
                input: json!({"sql": "insert into t values (1)"}),
            },
            ToolCall {
                id: "c2".into(),
                name: "run_sql".into(),
                input: json!({"sql": "select pg_sleep(60)"}),
            },
        ];
        let mut c = Conversation::new();
        c.ask("q".into());
        c.on_assistant(AssistantTurn {
            text: String::new(),
            thinking: String::new(),
            calls: calls.to_vec(),
            raw: json!([]),
        });
        let i1 = c.on_call(&calls[0]);
        let i2 = c.on_call(&calls[1]);
        let ran = ToolOutput {
            call_id: "c1".into(),
            content: "1 row affected".into(),
            is_error: false,
        };
        let ok = CallStatus::Ok {
            rows: Some(1),
            elapsed_ms: 3,
        };
        c.finish_call(i1, ok.clone(), &ran);
        c.cancel();
        let Some(Turn::ToolResults(o)) = c.turns.last() else {
            panic!("{:?}", c.turns);
        };
        assert_eq!(o.len(), 2);
        assert_eq!(o[0], ran);
        assert_eq!(o[1].call_id, "c2");
        assert_eq!(o[1].content, CANCELLED_BY_USER);
        assert!(o[1].is_error);
        assert!(matches!(&c.items[i1], Item::Call(x) if x.status == ok));
        assert!(
            matches!(&c.items[i2], Item::Call(x) if x.status == CallStatus::Failed(CallNote::Cancelled))
        );
        // The next step starts with none answered.
        c.ask("again".into());
        c.on_assistant(AssistantTurn {
            text: String::new(),
            thinking: String::new(),
            calls: calls[..1].to_vec(),
            raw: json!([]),
        });
        c.cancel();
        let Some(Turn::ToolResults(o)) = c.turns.last() else {
            panic!("{:?}", c.turns);
        };
        assert_eq!(o[0].content, CANCELLED_BY_USER);
    }

    /// The transcript shows every note through `Msg` (both languages);
    /// the model keeps the English text.
    #[test]
    fn call_notes_are_localized_for_the_transcript_only() {
        let notes = [
            CallNote::Rejected(Rejection::NotReadOnly, Language::GENERIC),
            CallNote::Rejected(Rejection::SessionSetting, Language::GENERIC),
            CallNote::Declined,
            CallNote::Cancelled,
            CallNote::Timeout {
                secs: 60,
                detail: None,
            },
            CallNote::StructureTimeout { secs: 60 },
            CallNote::NoSchema("app".into()),
            CallNote::NoTable {
                schema: "app".into(),
                table: "x".into(),
            },
            CallNote::NoConnection,
            CallNote::NoSession,
            CallNote::ConnectionChanged,
            CallNote::BadCall("run_sql: missing field `sql`".into()),
        ];
        for n in &notes {
            let en = n.text(Locale::En);
            let pt = n.text(Locale::PtBr);
            assert_ne!(en, pt, "{n:?}");
            assert!(!n.for_model().is_empty());
        }
        assert_eq!(
            CallNote::NoTable {
                schema: "app".into(),
                table: "x".into()
            }
            .for_model(),
            "no table app.x"
        );
        assert_eq!(
            CallNote::Rejected(Rejection::Several, Language::GENERIC).for_model(),
            Rejection::Several.message(Language::GENERIC)
        );
        assert_eq!(
            CallNote::Timeout {
                secs: 1,
                detail: None
            }
            .for_model(),
            "query timed out after 1 s"
        );
        assert_eq!(
            CallNote::NoTable {
                schema: "app".into(),
                table: "x".into()
            }
            .text(Locale::PtBr),
            "tabela app.x não existe"
        );
        assert_eq!(CallNote::Db("erro".into()).text(Locale::En), "erro");
    }

    #[test]
    fn calls_are_named_and_selected() {
        let mut c = Conversation::new();
        c.ask("q".into());
        c.on_call(&ToolCall {
            id: "a".into(),
            name: "run_sql".into(),
            input: json!({"sql": "select 1"}),
        });
        c.on_call(&ToolCall {
            id: "b".into(),
            name: "describe_table".into(),
            input: json!({"table": "orders"}),
        });
        c.on_call(&ToolCall {
            id: "c".into(),
            name: "list_schemas".into(),
            input: json!({}),
        });
        let names: Vec<_> = c
            .items
            .iter()
            .filter_map(|i| match i {
                Item::Call(c) => Some((c.sql_or_name.as_str(), c.is_sql)),
                _ => None,
            })
            .collect();
        assert_eq!(
            names,
            [
                ("select 1", true),
                ("describe_table(orders)", false),
                ("list_schemas", false)
            ]
        );
        assert!(c.move_selection(true));
        assert_eq!(c.selected, Some(3));
        c.move_selection(true);
        c.move_selection(true);
        c.move_selection(true);
        assert_eq!(c.selected, Some(1));
        c.toggle_selected();
        assert!(c.selected_call().unwrap().expanded);
        c.move_selection(false);
        c.move_selection(false);
        assert_eq!(c.selected, Some(3));
        c.move_selection(false);
        assert_eq!(c.selected, None);
        assert!(!Conversation::new().move_selection(true));
    }

    #[test]
    fn refusal_and_step_limit_leave_a_notice() {
        let mut c = Conversation::new();
        c.ask("q".into());
        c.on_finished(StopReason::Refusal, Usage::default());
        assert_eq!(c.items.last(), Some(&Item::Notice(Msg::AiRefused)));
        c.ask("q".into());
        c.on_step_limit(Usage::default());
        assert_eq!(c.items.last(), Some(&Item::Notice(Msg::AiStepLimit)));
    }
}
