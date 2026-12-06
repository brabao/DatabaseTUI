//! The AI tab's glue: one conversation per editor tab, the agent task of
//! the question in flight, the input line and the tab's actions.
//!
//! The agent runs on the tokio runtime ([`spawn_turn`]); its events come
//! back as [`AppEvent::Agent`](super::event::AppEvent::Agent) and are
//! applied to the conversation that waits for them. Every question gets a
//! fresh [`ConversationId`], so the events of a question that was
//! cancelled, or of a conversation that was dropped (its tab closed, its
//! connection changed), find nobody and are ignored.
//!
//! The tools run here, on the UI thread, without any I/O of their own: the
//! structure tools answer from the [`MetadataCache`] and load what is
//! missing, and `run_sql` runs its statement, through the conversation's
//! own database session ([`AgentSession`], design §5.1), opened by the
//! first call that needs it, read-only in Read-only mode and closed with
//! the conversation. Its events come back as
//! [`AppEvent::Session`](super::event::AppEvent::Session) with the
//! session's id (taken from the same counter as the editor's sessions) and
//! are routed here ([`App::on_ai_session`]). At most one call is pending
//! per conversation: the agent waits for each answer before the next call.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use jiff::Timestamp;
use tokio::task::JoinHandle;

use super::keys::Action;
use super::layout::{BottomTab, Focus};
use super::App;
use crate::ai::agent::{spawn_turn, AgentEvent, ConversationId, ToolReply, TurnSpec};
use crate::ai::conversation::{CallStatus, Conversation};
use crate::ai::guard::{self, AgentMode, Verdict};
use crate::ai::prompt::{system_prompt, PromptContext};
use crate::ai::provider::{DefaultProviders, Provider, ProviderFactory};
use crate::ai::tools::{self, EditorContext, Limits, ToolInput};
use crate::ai::types::{ToolCall, ToolOutput};
use crate::clipboard::CopyResult;
use crate::config::connections::ConnectionConfig;
use crate::config::settings::{AiSettings, ProviderSettings};
use crate::db::types::{
    Column, ExecSummary, ForeignKey, SchemaInfo, StatementKind, TableDetail, TableInfo, TxMode,
    Value,
};
use crate::db::worker::{
    spawn_session, MetadataRequest, MetadataResponse, SessionCommand, SessionEvent, SessionHandle,
    SessionId, SessionSpec, PAGE_SIZE,
};
use crate::db::{ConnectContext, DbError};
use crate::i18n::{tr, trf, Msg};
use crate::metadata::{MetaKey, MetadataCache};
use crate::output::{NewEntry, RunSource, RunStatus};
use crate::secrets::Secret;
use crate::sql::{classify, Dialect};
use crate::ui::ai_panel::{AiBlocker, AiPanel};
use crate::ui::input_line::{InputOutcome, LineInput};
use crate::ui::statusbar::MessageLevel;
use crate::ui::Theme;

/// How long after cancelling a timed-out statement the agent waits for the
/// database to give it up before dropping the session.
const CANCEL_GRACE: Duration = Duration::from_secs(5);

/// What `run_sql` answers for a statement that would need the user's
/// confirmation (Free mode; the dialogs come with the Free mode's
/// transaction).
const NEEDS_CONFIRMATION: &str = "This statement needs the user's confirmation, which cannot \
                                  be asked yet. Tell the user to run it themselves.";

/// The AI tab's state.
pub(super) struct AiState {
    /// The conversations, by editor tab id.
    convs: HashMap<u64, AiConv>,
    /// Builds the provider of each question.
    factory: Arc<dyn ProviderFactory>,
    /// Last id given to a question.
    next_conv: ConversationId,
    /// The input line (shared by every tab).
    input: LineInput,
    /// The API key from `ANTHROPIC_API_KEY`, if set (never shown).
    env_key: Option<Secret>,
    /// The `[ai]` settings.
    settings: AiSettings,
    /// The provider made for the last question, with the entry name and
    /// settings it was made from; reused while they (and the factory and
    /// the key, whose setters clear it) stay the same.
    provider: Option<CachedProvider>,
}

/// A provider kept between questions (see [`AiState::provider`]).
struct CachedProvider {
    /// The `[ai.providers]` entry it was made from.
    name: String,
    /// That entry's settings.
    cfg: ProviderSettings,
    /// The provider.
    provider: Arc<dyn Provider>,
}

/// One editor tab's conversation.
pub(super) struct AiConv {
    /// The id of the conversation's current (or last) question; events of
    /// any other id are stale.
    id: ConversationId,
    /// The connection the conversation is about.
    connection_id: String,
    /// The conversation.
    conv: Conversation,
    /// The agent task of the question in flight.
    task: Option<JoinHandle<()>>,
    /// The provider's label for the header.
    label: String,
    /// The agent's database session, once a tool needed it.
    session: Option<AgentSession>,
}

/// The agent's own database session (design §5.1): same connection as the
/// editor tab, separate from the tab's session.
pub(super) struct AgentSession {
    /// The worker.
    handle: SessionHandle,
    /// Whether it was opened read-only (Read-only mode).
    read_only: bool,
    /// The database it was asked to open (the tab's then).
    database: Option<String>,
    /// The database it reported once connected.
    connected_db: Option<String>,
    /// The call waiting for it.
    pending: Option<PendingCall>,
}

/// A tool call waiting for the agent's session.
pub(super) struct PendingCall {
    /// Where the answer goes.
    reply: ToolReply,
    /// The call's id.
    call_id: String,
    /// What it waits for.
    kind: PendingKind,
    /// When the call started.
    since: Instant,
    /// The call's transcript item.
    item: usize,
}

/// What a [`PendingCall`] waits for.
pub(super) enum PendingKind {
    /// The rows of a `run_sql` statement.
    Sql(SqlRun),
    /// A metadata answer for a structure tool.
    Metadata(Box<MetaLoad>),
}

/// A `run_sql` statement running on the agent's session.
pub(super) struct SqlRun {
    /// The run's id (from the app's run counter).
    run_id: u64,
    /// The statement.
    sql: String,
    /// When it was sent (for the history).
    at: Timestamp,
    /// Whether it returns rows (`Columns` came).
    has_result: bool,
    /// Its columns.
    columns: Vec<Column>,
    /// The rows received so far (at most `max_rows` + 1 are kept).
    rows: Vec<Vec<Value>>,
    /// Rows received in the current page (a full page waits for
    /// `FetchMore`).
    page: usize,
    /// Whether it was cancelled for running past `query_timeout`.
    timed_out: bool,
}

/// A structure tool waiting for one metadata answer.
pub(super) struct MetaLoad {
    /// The cache key of the tab.
    key: MetaKey,
    /// The cache generation the request was sent at.
    generation: u64,
    /// The request.
    request: MetadataRequest,
    /// The tool call.
    input: ToolInput,
    /// What the call loaded so far.
    got: Got,
}

/// The metadata a structure tool loaded for itself: it answers from these
/// first, then from the cache (which may be older).
#[derive(Debug, Default)]
pub(super) struct Got {
    schemas: Option<Vec<SchemaInfo>>,
    tables: Option<Vec<TableInfo>>,
    detail: Option<TableDetail>,
    fks: Option<Vec<ForeignKey>>,
}

/// The answer to one tool call: what the model gets and what the
/// transcript shows.
struct Answer {
    content: String,
    is_error: bool,
    status: CallStatus,
}

impl Answer {
    fn ok(content: String, rows: Option<u64>, elapsed: Duration) -> Answer {
        Answer {
            content,
            is_error: false,
            status: CallStatus::Ok {
                rows,
                elapsed_ms: u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX),
            },
        }
    }

    fn failed(msg: impl Into<String>) -> Answer {
        let msg = msg.into();
        Answer {
            content: msg.clone(),
            is_error: true,
            status: CallStatus::Failed(msg),
        }
    }

    fn refused(msg: &str) -> Answer {
        Answer {
            content: msg.to_string(),
            is_error: true,
            status: CallStatus::Refused(msg.to_string()),
        }
    }
}

/// How a `run_sql` statement ended, for its history entry.
struct RunEnd {
    status: RunStatus,
    kind: StatementKind,
    rows: Option<u64>,
    partial: bool,
    duration: Duration,
    error: Option<String>,
}

impl AiState {
    /// The state at startup: no conversation, the real providers, the key
    /// from the environment.
    pub(super) fn new(settings: AiSettings) -> AiState {
        let env_key = std::env::var("ANTHROPIC_API_KEY")
            .ok()
            .filter(|k| !k.trim().is_empty())
            .map(Secret::new);
        AiState {
            convs: HashMap::new(),
            factory: Arc::new(DefaultProviders),
            next_conv: 0,
            input: LineInput {
                text: String::new(),
                editing: true,
            },
            env_key,
            settings,
            provider: None,
        }
    }
}

/// What the agent's session for `read_only` mode is opened with: the tab's
/// connection and database, autocommit, read-only in Read-only mode.
fn agent_spec(
    config: ConnectionConfig,
    database: Option<String>,
    read_only: bool,
    ctx: ConnectContext,
    timeout: Duration,
) -> SessionSpec {
    SessionSpec {
        config,
        database,
        ctx,
        timeout,
        mode: TxMode::Auto,
        read_only,
    }
}

impl App {
    /// Replaces the factory that builds the AI providers (tests use a
    /// scripted one).
    pub fn set_provider_factory(&mut self, f: Arc<dyn ProviderFactory>) {
        self.ai.factory = f;
        self.ai.provider = None;
    }

    /// Sets the AI provider's API key (`None`: no key). At startup it
    /// comes from `ANTHROPIC_API_KEY`.
    pub fn set_ai_env_key(&mut self, key: Option<String>) {
        self.ai.env_key = key.filter(|k| !k.trim().is_empty()).map(Secret::new);
        self.ai.provider = None;
    }

    /// The active editor tab's AI conversation, if it has one.
    pub fn ai_conversation(&self) -> Option<&Conversation> {
        self.ai.convs.get(&self.tabs.active().id).map(|c| &c.conv)
    }

    /// The id of the active tab's question in flight (tests).
    #[doc(hidden)]
    pub fn ai_question_id(&self) -> Option<ConversationId> {
        self.ai
            .convs
            .get(&self.tabs.active().id)
            .filter(|c| c.task.is_some())
            .map(|c| c.id)
    }

    /// The id of the active tab's agent session, if one is open (tests).
    #[doc(hidden)]
    pub fn ai_session_id(&self) -> Option<SessionId> {
        self.ai
            .convs
            .get(&self.tabs.active().id)
            .and_then(|c| c.session.as_ref())
            .map(|s| s.handle.id)
    }

    /// Aborts every agent task and closes every agent session (the app is
    /// closing).
    pub(super) fn ai_shutdown(&mut self) {
        let convs: Vec<AiConv> = self.ai.convs.drain().map(|(_, c)| c).collect();
        for c in convs {
            self.ai_drop_conv(c);
        }
    }

    /// Stops a conversation that goes away: its question and its session.
    fn ai_drop_conv(&mut self, c: AiConv) {
        if let Some(t) = c.task {
            t.abort();
        }
        if let Some(s) = c.session {
            self.ai_close_session(&c.connection_id, s);
        }
    }

    /// Whether the AI tab is shown and focused.
    pub(super) fn ai_focused(&self) -> bool {
        self.focus == Focus::Bottom && self.vis.bottom == Some(BottomTab::Ai)
    }

    /// Shows and focuses the AI tab (an AI action run from the palette
    /// acts there).
    fn focus_ai(&mut self) {
        if !self.ai_focused() || self.vis.fullscreen {
            self.vis.fullscreen = false;
            self.vis.bottom = Some(BottomTab::Ai);
            self.focus = Focus::Bottom;
        }
    }

    /// Why the active tab cannot ask the agent now, if so.
    fn ai_blocker(&self) -> Option<AiBlocker> {
        let tab = self.tabs.active();
        let conn = tab
            .connection_id
            .as_deref()
            .and_then(|id| self.store.get(id));
        if conn.is_none() {
            let key = self.bindings.key_hint(Action::ChooseConnection);
            return Some(AiBlocker::NoConnection { key });
        }
        if self.ai.settings.active().is_none() {
            return Some(AiBlocker::ConfigInvalid {
                name: self.ai.settings.provider.clone(),
            });
        }
        if self.ai.env_key.is_none() {
            return Some(AiBlocker::NoKey);
        }
        None
    }

    /// What the system prompt says about tab `tab_id`'s connection.
    fn ai_prompt_context(&self, tab_id: u64) -> PromptContext {
        let tab = self.tabs.get(tab_id);
        let conn = tab
            .and_then(|t| t.connection_id.as_deref())
            .and_then(|id| self.store.get(id));
        PromptContext {
            engine: conn.map_or_else(String::new, |c| c.kind.product().name().to_string()),
            version: String::new(),
            database: tab.and_then(|t| t.database.clone()),
            search_path: Vec::new(),
            tables: None,
        }
    }

    /// `Enter` in the AI tab: sends the typed question to the agent,
    /// unless the tab has no connection, no valid `[ai]` setting or no
    /// key, or a question is still being answered (the text stays).
    pub(super) fn ai_send(&mut self) {
        self.focus_ai();
        let question = self.ai.input.text.trim().to_string();
        if question.is_empty() {
            return;
        }
        if let Some(b) = self.ai_blocker() {
            self.set_status(b.message(crate::i18n::locale()), MessageLevel::Warning);
            return;
        }
        let tab = self.tabs.active();
        let tab_id = tab.id;
        let Some(conn_id) = tab.connection_id.clone() else {
            return;
        };
        if self.ai.convs.get(&tab_id).is_some_and(|c| c.task.is_some()) {
            let key = self.bindings.key_hint(Action::Cancel);
            self.set_status(trf(Msg::AiBusy, &[("key", &key)]), MessageLevel::Warning);
            return;
        }
        let Some(provider) = self.ai_provider() else {
            return;
        };
        let system = system_prompt(&self.ai_prompt_context(tab_id));
        let max_steps = self.ai.settings.agent.max_steps;
        self.ai.next_conv += 1;
        let id = self.ai.next_conv;
        let entry = self.ai.convs.entry(tab_id).or_insert_with(|| AiConv {
            id,
            connection_id: conn_id,
            conv: Conversation::new(),
            task: None,
            label: String::new(),
            session: None,
        });
        entry.id = id;
        entry.label = provider.label();
        entry.conv.ask(question);
        let spec = TurnSpec {
            provider,
            system,
            history: entry.conv.turns.clone(),
            max_steps,
        };
        entry.task = Some(spawn_turn(&self.rt, id, spec, self.events.clone()));
        self.ai.input.text.clear();
    }

    /// The provider for a question: the cached one while the active entry
    /// is the same, else a new one from the factory (`None` without an
    /// entry or a key, which `ai_blocker` reports). Making one is cheap
    /// (the HTTP client is built by its first request, off this thread).
    fn ai_provider(&mut self) -> Option<Arc<dyn Provider>> {
        let ai = &mut self.ai;
        let (name, cfg) = ai.settings.active()?;
        let key = ai.env_key.as_ref()?;
        if let Some(c) = &ai.provider {
            if c.name == name && c.cfg == *cfg {
                return Some(c.provider.clone());
            }
        }
        let provider = ai
            .factory
            .make(name, cfg, Secret::new(key.expose().to_string()));
        ai.provider = Some(CachedProvider {
            name: name.to_string(),
            cfg: cfg.clone(),
            provider: provider.clone(),
        });
        Some(provider)
    }

    /// An event of the agent task of question `id`; ignored unless a
    /// conversation still waits for that question.
    pub(super) fn on_agent(&mut self, id: ConversationId, ev: AgentEvent) {
        let Some((&tab_id, c)) = self
            .ai
            .convs
            .iter_mut()
            .find(|(_, c)| c.id == id && c.task.is_some())
        else {
            return;
        };
        let conv = &mut c.conv;
        match ev {
            AgentEvent::Delta(d) => conv.on_delta(d),
            AgentEvent::Assistant(t) => conv.on_assistant(t),
            AgentEvent::ToolCall { call, reply } => {
                let item = conv.on_call(&call);
                self.ai_tool_call(tab_id, item, call, reply);
            }
            AgentEvent::ToolResults(outs) => conv.on_results(outs),
            AgentEvent::Finished { stop, usage } => {
                conv.on_finished(stop, usage);
                c.task = None;
            }
            AgentEvent::StepLimit { usage } => {
                conv.on_step_limit(usage);
                c.task = None;
            }
            AgentEvent::Failed { error, usage } => {
                conv.on_failed(error.localized(), usage);
                c.task = None;
            }
        }
    }

    /// `F9` in the AI tab: stops the active tab's question, if one is in
    /// flight; `false` leaves the key to the editor's cancel.
    pub(super) fn ai_cancel(&mut self) -> bool {
        if !self.ai_focused() {
            return false;
        }
        let tab_id = self.tabs.active().id;
        let Some(c) = self.ai.convs.get_mut(&tab_id) else {
            return false;
        };
        let Some(task) = c.task.take() else {
            return false;
        };
        task.abort();
        c.conv.cancel();
        // The statement it waits for stops too.
        let pending = c.session.as_mut().and_then(|s| s.pending.take());
        if let Some(p) = pending {
            self.ai_abandon(tab_id, p);
        }
        true
    }

    /// Drops the conversations whose editor tab closed or changed
    /// connection, stopping their questions.
    pub(super) fn sync_ai(&mut self) {
        let stale: Vec<u64> = self
            .ai
            .convs
            .iter()
            .filter(|(tab_id, c)| {
                self.tabs
                    .get(**tab_id)
                    .is_none_or(|t| t.connection_id.as_deref() != Some(c.connection_id.as_str()))
            })
            .map(|(id, _)| *id)
            .collect();
        for id in stale {
            if let Some(c) = self.ai.convs.remove(&id) {
                self.ai_drop_conv(c);
            }
        }
    }

    /// Starts the active tab's conversation over (in Read-only mode).
    pub(super) fn ai_new_conversation(&mut self) {
        self.focus_ai();
        let tab_id = self.tabs.active().id;
        if let Some(c) = self.ai.convs.remove(&tab_id) {
            self.ai_drop_conv(c);
        }
    }

    /// Switches the active tab's agent between Read-only and Free mode
    /// (the conversation starts here if needed).
    pub(super) fn ai_toggle_mode(&mut self) {
        self.focus_ai();
        let tab = self.tabs.active();
        let tab_id = tab.id;
        let Some(conn_id) = tab
            .connection_id
            .clone()
            .filter(|id| self.store.get(id).is_some())
        else {
            let key = self.bindings.key_hint(Action::ChooseConnection);
            let msg = AiBlocker::NoConnection { key }.message(crate::i18n::locale());
            self.set_status(msg, MessageLevel::Warning);
            return;
        };
        self.ai
            .convs
            .entry(tab_id)
            .or_insert_with(|| AiConv {
                id: 0,
                connection_id: conn_id,
                conv: Conversation::new(),
                task: None,
                label: String::new(),
                session: None,
            })
            .conv
            .toggle_mode();
    }

    /// The active tab's conversation, mutable.
    fn ai_conv_mut(&mut self) -> Option<&mut Conversation> {
        let tab_id = self.tabs.active().id;
        self.ai.convs.get_mut(&tab_id).map(|c| &mut c.conv)
    }

    /// The selected call's SQL; otherwise says why there is none.
    fn ai_selected_sql(&mut self) -> Option<String> {
        let call = self
            .ai_conversation()
            .and_then(Conversation::selected_call)
            .map(|c| (c.is_sql, c.sql_or_name.clone()));
        match call {
            None => {
                self.set_status(tr(Msg::AiNoCallSelected), MessageLevel::Warning);
                None
            }
            Some((false, _)) => {
                self.set_status(tr(Msg::AiCallNotSql), MessageLevel::Warning);
                None
            }
            Some((true, sql)) => Some(sql),
        }
    }

    /// `Space` on a selected call: expands or collapses it.
    pub(super) fn ai_expand_call(&mut self) {
        self.focus_ai();
        match self.ai_conv_mut() {
            Some(c) if c.selected_call().is_some() => c.toggle_selected(),
            _ => self.set_status(tr(Msg::AiNoCallSelected), MessageLevel::Warning),
        }
    }

    /// `y` on a selected call: copies its SQL.
    pub(super) fn ai_copy_sql(&mut self) {
        self.focus_ai();
        if let Some(sql) = self.ai_selected_sql() {
            if self.clipboard.copy(sql) == CopyResult::TooLargeForTerminal {
                self.set_status(tr(Msg::ClipboardTooLarge), MessageLevel::Warning);
            } else {
                self.set_status(tr(Msg::AiCopiedSql), MessageLevel::Info);
            }
        }
    }

    /// `o` on a selected call: opens its SQL in a new console of the same
    /// connection (and database), to run it with the full grid.
    pub(super) fn ai_open_in_console(&mut self) {
        self.focus_ai();
        let Some(sql) = self.ai_selected_sql() else {
            return;
        };
        let tab = self.tabs.active();
        let conn = tab.connection_id.clone();
        let database = tab.database.clone();
        self.tabs.open_console_with(&sql);
        let new = self.tabs.active_mut();
        new.connection_id = conn;
        new.database = database;
        self.focus = Focus::Editor;
    }

    /// The palette's "set the API key": for now the key comes from the
    /// environment only, and this says whether it is there.
    pub(super) fn ai_set_key(&mut self) {
        self.focus_ai();
        if self.ai.env_key.is_some() {
            self.set_status(tr(Msg::AiKeyFromEnv), MessageLevel::Info);
        } else {
            self.set_status(tr(Msg::AiNoKey), MessageLevel::Warning);
        }
    }

    /// Scrolls the transcript up (`up`) or down by `n` lines.
    pub(super) fn ai_scroll(&mut self, up: bool, n: usize) {
        let n = u16::try_from(n).unwrap_or(u16::MAX);
        if let Some(c) = self.ai_conv_mut() {
            c.scroll = if up {
                c.scroll.saturating_add(n)
            } else {
                c.scroll.saturating_sub(n)
            };
        }
    }

    /// Whether the AI tab's input line takes typing (no call selected).
    pub(super) fn ai_typing(&self) -> bool {
        self.ai_conversation().is_none_or(|c| c.selected.is_none())
    }

    /// A key in the focused AI tab, before the action table. While typing,
    /// characters and `Backspace` go to the input line (so `Space`, `y`
    /// and `o` type), `↑`/`↓` with the input empty select a call and
    /// `PgUp`/`PgDn` scroll; the tab's other keys (`Enter`, `Ctrl+N`, the
    /// mode) and the global ones are left to the table. With a call
    /// selected, `↑`/`↓` move the selection, `Esc` goes back to typing,
    /// the bound keys act on the call and any other character goes back
    /// to typing with it. `true` when the key was used here.
    pub(super) fn ai_input_key(&mut self, k: &KeyEvent) -> bool {
        let cx = self.key_context();
        let action = self.bindings.action_for(k, cx);
        let plain = !k
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT);
        if !self.ai_typing() {
            let Some(c) = self.ai_conv_mut() else {
                return false;
            };
            match k.code {
                KeyCode::Esc if plain => {
                    c.selected = None;
                    return true;
                }
                KeyCode::Up | KeyCode::Down if plain => {
                    c.move_selection(k.code == KeyCode::Up);
                    return true;
                }
                _ => {}
            }
            if action.is_some() {
                return false;
            }
            if matches!(k.code, KeyCode::Char(_) | KeyCode::Backspace) {
                c.selected = None;
            } else {
                return false;
            }
        } else {
            if matches!(
                action,
                Some(Action::AiSend | Action::AiNewConversation | Action::AiToggleMode)
            ) {
                return false;
            }
            match k.code {
                KeyCode::Up | KeyCode::Down if plain && self.ai.input.text.is_empty() => {
                    if let Some(c) = self.ai_conv_mut() {
                        c.move_selection(k.code == KeyCode::Up);
                    }
                    return true;
                }
                KeyCode::PageUp | KeyCode::PageDown if plain => {
                    self.ai_scroll(k.code == KeyCode::PageUp, AI_PAGE);
                    return true;
                }
                KeyCode::Enter | KeyCode::Esc => return false,
                _ => {}
            }
        }
        self.ai.input.editing = true;
        matches!(self.ai.input.key(k), InputOutcome::Edited)
    }

    /// The AI tab of the active editor tab, ready to draw.
    pub(super) fn ai_panel<'a>(&'a self, focused: bool, theme: &'a Theme) -> AiPanel<'a> {
        let tab = self.tabs.active();
        let conv = self.ai.convs.get(&tab.id);
        let connection = tab
            .connection_id
            .as_deref()
            .and_then(|id| self.store.get(id))
            .map(|c| c.name.as_str());
        let model = match conv.filter(|c| !c.label.is_empty()) {
            Some(c) => c.label.as_str(),
            None => self
                .ai
                .settings
                .active()
                .map_or(self.ai.settings.provider.as_str(), |(_, p)| {
                    p.model.as_str()
                }),
        };
        AiPanel {
            conv: conv.map(|c| &c.conv),
            connection,
            database: tab.database.as_deref(),
            model,
            blocker: self.ai_blocker(),
            input: &self.ai.input.text,
            focused,
            theme,
            locale: crate::i18n::locale(),
        }
    }

    /// Keeps the active tab's scroll within what the AI tab in `area` can
    /// show.
    pub(super) fn clamp_ai_scroll(&mut self, area: ratatui::layout::Rect) {
        let theme = Theme::default();
        let max = self.ai_panel(false, &theme).max_scroll(area);
        if let Some(c) = self.ai_conv_mut() {
            c.scroll = c.scroll.min(max);
        }
    }
}

/// Lines one `PgUp`/`PgDn` scrolls the transcript.
const AI_PAGE: usize = 10;

/// What a structure tool can answer from what is loaded.
enum Lookup {
    /// The answer (or the error for the model).
    Done(Result<String, String>),
    /// This must be loaded first.
    Need(MetadataRequest),
}

/// `wanted` among `names`: the same name, else the only one that differs
/// in case.
fn find_name<'a>(
    mut names: impl Iterator<Item = &'a str> + Clone,
    wanted: &str,
) -> Option<&'a str> {
    if let Some(n) = names.clone().find(|n| *n == wanted) {
        return Some(n);
    }
    let first = names.find(|n| n.eq_ignore_ascii_case(wanted))?;
    match names.find(|n| n.eq_ignore_ascii_case(wanted)) {
        Some(_) => None,
        None => Some(first),
    }
}

/// Answers a structure tool from `got` (loaded by the call itself), then
/// from `cache`. A schema or table missing from a list that came from the
/// cache is looked up again (the list may be old); missing from a list
/// the call loaded, it is an error for the model.
fn lookup(cache: &MetadataCache, key: &MetaKey, input: &ToolInput, got: &Got) -> Lookup {
    let (schemas, fresh) = match (&got.schemas, cache.schemas(key)) {
        (Some(s), _) => (s.as_slice(), true),
        (None, Some(s)) => (s, false),
        (None, None) => return Lookup::Need(MetadataRequest::Schemas),
    };
    let (schema, table) = match input {
        ToolInput::ListSchemas => return Lookup::Done(Ok(tools::format_schemas(schemas))),
        ToolInput::ListTables { schema } => (schema, None),
        ToolInput::DescribeTable { schema, table } => (schema, Some(table)),
        ToolInput::EditorContext | ToolInput::RunSql { .. } => {
            return Lookup::Done(Err("not a structure tool".to_string()))
        }
    };
    let missing = || match table {
        Some(t) => format!("no table {schema}.{t}"),
        None => format!("no schema {schema}"),
    };
    let Some(s) = find_name(schemas.iter().map(|s| s.name.as_str()), schema) else {
        return if fresh {
            Lookup::Done(Err(missing()))
        } else {
            Lookup::Need(MetadataRequest::Schemas)
        };
    };
    let list_tables = || MetadataRequest::Tables {
        schema: s.to_string(),
    };
    let (tables, fresh) = match (&got.tables, cache.tables(key, s)) {
        (Some(t), _) => (t.as_slice(), true),
        (None, Some(t)) => (t, false),
        (None, None) => return Lookup::Need(list_tables()),
    };
    let Some(table) = table else {
        return Lookup::Done(Ok(tools::format_tables(tables)));
    };
    let Some(t) = find_name(tables.iter().map(|t| t.name.as_str()), table) else {
        return if fresh {
            Lookup::Done(Err(missing()))
        } else {
            Lookup::Need(list_tables())
        };
    };
    let Some(detail) = got.detail.as_ref().or_else(|| cache.table(key, s, t)) else {
        return Lookup::Need(MetadataRequest::Table {
            schema: s.to_string(),
            table: t.to_string(),
        });
    };
    let Some(fks) = got.fks.as_deref().or_else(|| cache.foreign_keys(key, s)) else {
        return Lookup::Need(MetadataRequest::ForeignKeys {
            schema: s.to_string(),
        });
    };
    let to: Vec<ForeignKey> = fks
        .iter()
        .filter(|fk| fk.to_schema == s && fk.to_table == t)
        .cloned()
        .collect();
    Lookup::Done(Ok(tools::format_table(detail, &to)))
}

/// Keeps a metadata answer in what the call loaded.
fn keep(got: &mut Got, resp: MetadataResponse) {
    match resp {
        MetadataResponse::Schemas(s) => got.schemas = Some(s),
        MetadataResponse::Tables { tables, .. } => got.tables = Some(tables),
        MetadataResponse::Table(d) => got.detail = Some(d),
        MetadataResponse::ForeignKeys { fks, .. } => got.fks = Some(fks),
        MetadataResponse::Databases(_)
        | MetadataResponse::SearchPath(_)
        | MetadataResponse::Columns { .. } => {}
    }
}

impl App {
    /// The connection of tab `tab_id`, if it has a known one.
    fn ai_connection(&self, tab_id: u64) -> Option<ConnectionConfig> {
        let id = self.tabs.get(tab_id)?.connection_id.as_deref()?;
        self.store.get(id).cloned()
    }

    /// Runs the model's tool call for the conversation of tab `tab_id`
    /// (`item` is its transcript entry): answered now, or once the agent's
    /// session answers.
    fn ai_tool_call(&mut self, tab_id: u64, item: usize, call: ToolCall, reply: ToolReply) {
        let since = Instant::now();
        let input = match tools::parse(&call) {
            Ok(input) => input,
            Err(e) => return self.ai_reply(tab_id, item, call.id, &reply, Answer::failed(e)),
        };
        match input {
            ToolInput::EditorContext => {
                let text = self.ai_editor_context(tab_id);
                let a = Answer::ok(text, None, since.elapsed());
                self.ai_reply(tab_id, item, call.id, &reply, a);
            }
            ToolInput::RunSql { sql } => self.ai_run_sql(tab_id, item, call.id, reply, sql),
            input => {
                let call = Called {
                    item,
                    call_id: call.id,
                    reply,
                    since,
                };
                self.ai_structure(tab_id, call, input, Got::default());
            }
        }
    }

    /// Sets the transcript entry `item` of tab `tab_id`'s conversation and
    /// sends the answer to the agent.
    fn ai_reply(
        &mut self,
        tab_id: u64,
        item: usize,
        call_id: String,
        reply: &ToolReply,
        a: Answer,
    ) {
        if let Some(c) = self.ai.convs.get_mut(&tab_id) {
            c.conv.finish_call(item, a.status, a.content.clone());
        }
        reply.send(ToolOutput {
            call_id,
            content: a.content,
            is_error: a.is_error,
        });
    }

    /// Answers a pending call.
    fn ai_reply_pending(&mut self, tab_id: u64, p: PendingCall, a: Answer) {
        self.ai_reply(tab_id, p.item, p.call_id, &p.reply, a);
    }

    /// `get_editor_context`: the statement under the cursor (or the
    /// selection) of tab `tab_id` and its last result.
    fn ai_editor_context(&mut self, tab_id: u64) -> String {
        let dialect = self.dialect_of(tab_id);
        let Some(tab) = self.tabs.get_mut(tab_id) else {
            return tools::format_editor_context(&EditorContext::default());
        };
        let (statement, selection) = match tab.run_selection() {
            Some((sel, _)) => (Some(sel), true),
            None => {
                tab.sync_tokens(dialect);
                let buf = &tab.buffer;
                let at = tab.tokens.statement_at(buf, buf.byte_offset(buf.cursor()));
                (at.map(|r| buf.slice_bytes(r)), false)
            }
        };
        let statement = statement
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let last = tab.results.current();
        let ctx = EditorContext {
            statement,
            selection,
            last_sql: last.map(|r| r.sql.clone()),
            last_columns: last.map_or_else(Vec::new, |r| {
                r.rs.columns().iter().map(|c| c.name.clone()).collect()
            }),
            last_rows: last.and_then(|r| {
                if r.rs.columns().is_empty() {
                    r.rs.summary.as_ref().and_then(|s| s.rows_affected)
                } else {
                    u64::try_from(r.rs.row_count()).ok()
                }
            }),
            last_error: last.and_then(|r| r.rs.error.clone()),
        };
        tools::format_editor_context(&ctx)
    }

    /// The agent session of tab `tab_id`'s conversation for its mode and
    /// the tab's database, opened (or reopened, after the mode or the
    /// database changed) if needed.
    fn ai_session(&mut self, tab_id: u64, cfg: &ConnectionConfig) -> Option<SessionHandle> {
        let database = self.tabs.get(tab_id)?.database.clone();
        let c = self.ai.convs.get_mut(&tab_id)?;
        let read_only = c.conv.mode == AgentMode::ReadOnly;
        if let Some(s) = &c.session {
            if s.read_only == read_only && s.database == database {
                return Some(s.handle.clone());
            }
        }
        let old = c.session.take();
        let conn_id = c.connection_id.clone();
        if let Some(old) = old {
            self.ai_close_session(&conn_id, old);
        }
        let id = self.next_session_id();
        let spec = agent_spec(
            cfg.clone(),
            database.clone(),
            read_only,
            self.connect_ctx(),
            self.connect_timeout,
        );
        let handle = spawn_session(&self.rt, id, spec, self.session_tx.clone());
        let c = self.ai.convs.get_mut(&tab_id)?;
        c.session = Some(AgentSession {
            handle: handle.clone(),
            read_only,
            database,
            connected_db: None,
            pending: None,
        });
        Some(handle)
    }

    /// Closes an agent session of connection `conn_id`; a statement it was
    /// running is recorded as cancelled.
    fn ai_close_session(&mut self, conn_id: &str, mut s: AgentSession) {
        s.handle.send(SessionCommand::Close);
        if let Some(PendingCall {
            kind: PendingKind::Sql(run),
            since,
            ..
        }) = s.pending.take()
        {
            let end = RunEnd {
                status: RunStatus::Cancelled,
                kind: StatementKind::Other,
                rows: None,
                partial: false,
                duration: since.elapsed(),
                error: None,
            };
            let entry = self.ai_entry(conn_id, &s, &run, end);
            self.record(entry);
        }
    }

    /// Stops waiting for a call the user cancelled: its statement is
    /// cancelled and recorded as such.
    fn ai_abandon(&mut self, tab_id: u64, p: PendingCall) {
        let PendingKind::Sql(run) = &p.kind else {
            return;
        };
        let Some(c) = self.ai.convs.get(&tab_id) else {
            return;
        };
        let Some(s) = &c.session else {
            return;
        };
        s.handle.send(SessionCommand::Cancel);
        let end = RunEnd {
            status: RunStatus::Cancelled,
            kind: StatementKind::Other,
            rows: None,
            partial: false,
            duration: p.since.elapsed(),
            error: None,
        };
        let entry = self.ai_entry(&c.connection_id, s, run, end);
        self.record(entry);
    }

    /// The history entry of a statement the agent ran.
    fn ai_entry(&self, conn_id: &str, s: &AgentSession, run: &SqlRun, end: RunEnd) -> NewEntry {
        let cfg = self.store.get(conn_id);
        let kind = match end.kind {
            StatementKind::Other => cfg.map_or(StatementKind::Other, |c| {
                classify(&run.sql, Dialect::for_kind(c.kind))
            }),
            k => k,
        };
        NewEntry {
            at: run.at,
            connection_id: conn_id.to_string(),
            connection_name: cfg.map_or_else(|| conn_id.to_string(), |c| c.name.clone()),
            sql: run.sql.clone(),
            kind,
            status: end.status,
            rows: end.rows,
            partial: end.partial,
            duration_ms: u64::try_from(end.duration.as_millis()).unwrap_or(u64::MAX),
            error: end.error,
            tab_key: None,
            stmt_offset: None,
            error_pos: None,
            database: s.connected_db.clone().or_else(|| s.database.clone()),
            source: RunSource::Agent,
        }
    }

    /// `list_schemas`, `list_tables`, `describe_table`: answered from what
    /// is loaded, or after asking the agent's session for what is missing.
    fn ai_structure(&mut self, tab_id: u64, call: Called, input: ToolInput, got: Got) {
        let key = self.completion_catalog(tab_id).map(|(k, _)| k);
        let (Some(key), Some(cfg)) = (key, self.ai_connection(tab_id)) else {
            return call.answer(
                self,
                tab_id,
                Answer::failed("the editor tab has no connection"),
            );
        };
        let request = match lookup(&self.cache, &key, &input, &got) {
            Lookup::Done(Ok(text)) => {
                let a = Answer::ok(text, None, call.since.elapsed());
                return call.answer(self, tab_id, a);
            }
            Lookup::Done(Err(e)) => return call.answer(self, tab_id, Answer::failed(e)),
            Lookup::Need(request) => request,
        };
        let Some(handle) = self.ai_session(tab_id, &cfg) else {
            return call.answer(self, tab_id, Answer::failed("no database session"));
        };
        let generation = self.cache.generation(&key);
        handle.send(SessionCommand::LoadMetadata {
            generation,
            request: request.clone(),
        });
        let load = MetaLoad {
            key,
            generation,
            request,
            input,
            got,
        };
        self.ai_set_pending(tab_id, call.pending(PendingKind::Metadata(Box::new(load))));
    }

    /// Makes `p` the call tab `tab_id`'s agent session waits for.
    fn ai_set_pending(&mut self, tab_id: u64, p: PendingCall) {
        if let Some(s) = self
            .ai
            .convs
            .get_mut(&tab_id)
            .and_then(|c| c.session.as_mut())
        {
            s.pending = Some(p);
        }
    }

    /// `run_sql`: checks the statement against the mode, then runs it on
    /// the agent's session.
    fn ai_run_sql(
        &mut self,
        tab_id: u64,
        item: usize,
        call_id: String,
        reply: ToolReply,
        sql: String,
    ) {
        let since = Instant::now();
        let call = Called {
            item,
            call_id,
            reply,
            since,
        };
        let mode = self.ai.convs.get(&tab_id).map(|c| c.conv.mode);
        let (Some(cfg), Some(mode)) = (self.ai_connection(tab_id), mode) else {
            return call.answer(
                self,
                tab_id,
                Answer::failed("the editor tab has no connection"),
            );
        };
        let dialect = Dialect::for_kind(cfg.kind);
        match guard::check(&sql, dialect, mode, cfg.production) {
            Err(r) => return call.answer(self, tab_id, Answer::refused(r.message())),
            Ok(Verdict::Run) => {}
            Ok(Verdict::ConfirmImplicitCommit | Verdict::ConfirmDestructive(_)) => {
                return call.answer(self, tab_id, Answer::refused(NEEDS_CONFIRMATION));
            }
        }
        let Some(handle) = self.ai_session(tab_id, &cfg) else {
            return call.answer(self, tab_id, Answer::failed("no database session"));
        };
        self.next_run += 1;
        let run_id = self.next_run;
        handle.send(SessionCommand::Execute {
            run_id,
            statements: vec![sql.clone()],
        });
        let run = SqlRun {
            run_id,
            sql,
            at: Timestamp::now(),
            has_result: false,
            columns: Vec::new(),
            rows: Vec::new(),
            page: 0,
            timed_out: false,
        };
        self.ai_set_pending(tab_id, call.pending(PendingKind::Sql(run)));
    }

    /// The connection of the conversation whose agent session is `id`.
    pub(super) fn ai_session_connection(&self, id: SessionId) -> Option<String> {
        self.ai
            .convs
            .values()
            .find(|c| c.session.as_ref().is_some_and(|s| s.handle.id == id))
            .map(|c| c.connection_id.clone())
    }

    /// An event of agent session `id` (see [`App::ai_session_connection`]).
    pub(super) fn on_ai_session(&mut self, id: SessionId, ev: SessionEvent) {
        let Some(tab_id) = self
            .ai
            .convs
            .iter()
            .find(|(_, c)| c.session.as_ref().is_some_and(|s| s.handle.id == id))
            .map(|(t, _)| *t)
        else {
            return;
        };
        match ev {
            SessionEvent::Connected { database, .. } => {
                if let Some(s) = self.ai_session_mut(tab_id) {
                    s.connected_db = database;
                }
            }
            SessionEvent::DatabaseChanged { database } => {
                if let Some(s) = self.ai_session_mut(tab_id) {
                    s.connected_db = database;
                }
            }
            SessionEvent::ConnectFailed(e) => self.ai_session_lost(tab_id, e.localized()),
            SessionEvent::Disconnected { error, .. } => {
                self.ai_session_lost(tab_id, error.localized());
            }
            SessionEvent::WorkerDied { message } => self.ai_session_lost(tab_id, message),
            SessionEvent::Columns { run_id, columns } => {
                if let Some(run) = self.ai_run_mut(tab_id, run_id) {
                    run.has_result = true;
                    run.columns = columns;
                }
            }
            SessionEvent::Rows {
                run_id,
                rows,
                complete,
            } => self.ai_rows(tab_id, run_id, rows, complete),
            SessionEvent::Done {
                run_id,
                summary,
                elapsed,
                ..
            } => self.ai_done(tab_id, run_id, &summary, elapsed),
            SessionEvent::Failed {
                run_id,
                error,
                elapsed,
                ..
            } => self.ai_failed(tab_id, run_id, error, elapsed),
            SessionEvent::Metadata {
                generation,
                request,
                result,
            } => self.ai_metadata(tab_id, generation, request, result),
            SessionEvent::CancelFailed { error } => {
                let timed_out = self
                    .ai_session_mut(tab_id)
                    .and_then(|s| s.pending.as_ref())
                    .is_some_and(|p| matches!(&p.kind, PendingKind::Sql(r) if r.timed_out));
                if timed_out {
                    let msg = format!("{} ({})", self.ai_timeout_text(), error.localized());
                    self.ai_session_lost(tab_id, msg);
                }
            }
            SessionEvent::Connecting { .. }
            | SessionEvent::Started { .. }
            | SessionEvent::Plan { .. }
            | SessionEvent::TxState { .. }
            | SessionEvent::TxDone { .. }
            | SessionEvent::TxNotice(_)
            | SessionEvent::Draining { .. } => {}
        }
    }

    fn ai_session_mut(&mut self, tab_id: u64) -> Option<&mut AgentSession> {
        self.ai.convs.get_mut(&tab_id)?.session.as_mut()
    }

    /// The statement `run_id` the agent's session of tab `tab_id` runs,
    /// if the agent still waits for it.
    fn ai_run_mut(&mut self, tab_id: u64, run_id: u64) -> Option<&mut SqlRun> {
        match &mut self.ai_session_mut(tab_id)?.pending.as_mut()?.kind {
            PendingKind::Sql(run) if run.run_id == run_id => Some(run),
            _ => None,
        }
    }

    /// What a statement that ran past `query_timeout` answers.
    fn ai_timeout_text(&self) -> String {
        format!(
            "query timed out after {} s",
            self.ai.settings.agent.query_timeout.as_secs()
        )
    }

    /// The agent's session of tab `tab_id` is gone (`msg` says why): the
    /// call waiting for it fails, and the next one opens another.
    fn ai_session_lost(&mut self, tab_id: u64, msg: String) {
        let Some(c) = self.ai.convs.get_mut(&tab_id) else {
            return;
        };
        let Some(mut s) = c.session.take() else {
            return;
        };
        let conn_id = c.connection_id.clone();
        s.handle.send(SessionCommand::Close);
        let Some(p) = s.pending.take() else {
            return;
        };
        if let PendingKind::Sql(run) = &p.kind {
            let end = RunEnd {
                status: RunStatus::Error,
                kind: StatementKind::Other,
                rows: None,
                partial: false,
                duration: p.since.elapsed(),
                error: Some(msg.clone()),
            };
            let entry = self.ai_entry(&conn_id, &s, run, end);
            self.record(entry);
        }
        self.ai_reply_pending(tab_id, p, Answer::failed(msg));
    }

    /// Takes the call tab `tab_id`'s agent session waits for, with the
    /// session.
    fn ai_take_pending(&mut self, tab_id: u64) -> Option<PendingCall> {
        self.ai_session_mut(tab_id)?.pending.take()
    }

    /// Rows of statement `run_id`: kept up to `max_rows` + 1; past that
    /// the agent gets `max_rows` of them and is told more exist, and the
    /// statement is stopped.
    fn ai_rows(&mut self, tab_id: u64, run_id: u64, rows: Vec<Vec<Value>>, complete: bool) {
        let max_rows = self.ai.settings.agent.max_rows;
        let Some(c) = self.ai.convs.get_mut(&tab_id) else {
            return;
        };
        let Some(s) = c.session.as_mut() else {
            return;
        };
        let Some(PendingCall {
            kind: PendingKind::Sql(run),
            ..
        }) = s.pending.as_mut()
        else {
            return;
        };
        if run.run_id != run_id {
            return;
        }
        run.page += rows.len();
        let room = (max_rows + 1).saturating_sub(run.rows.len());
        run.rows.extend(rows.into_iter().take(room));
        if run.rows.len() <= max_rows {
            if !complete && run.page >= PAGE_SIZE {
                run.page = 0;
                s.handle.send(SessionCommand::FetchMore);
            }
            return;
        }
        // Enough: the rest is not read.
        s.handle.send(SessionCommand::Cancel);
        let Some(p) = s.pending.take() else {
            return;
        };
        let PendingKind::Sql(mut run) = p.kind else {
            return;
        };
        run.rows.truncate(max_rows);
        let limits = Limits::from_settings(&self.ai.settings.agent);
        let text = tools::format_rows(&run.columns, &run.rows, true, &limits);
        let n = u64::try_from(run.rows.len()).ok();
        let elapsed = p.since.elapsed();
        let end = RunEnd {
            status: RunStatus::Ok,
            kind: StatementKind::Select,
            rows: n,
            partial: true,
            duration: elapsed,
            error: None,
        };
        self.ai_record_run(tab_id, &run, end);
        self.ai_reply(
            tab_id,
            p.item,
            p.call_id,
            &p.reply,
            Answer::ok(text, n, elapsed),
        );
    }

    /// Statement `run_id` ended well.
    fn ai_done(&mut self, tab_id: u64, run_id: u64, summary: &ExecSummary, elapsed: Duration) {
        if self.ai_run_mut(tab_id, run_id).is_none() {
            return;
        }
        let Some(p) = self.ai_take_pending(tab_id) else {
            return;
        };
        let PendingKind::Sql(run) = &p.kind else {
            return;
        };
        let (text, rows) = if run.has_result {
            let limits = Limits::from_settings(&self.ai.settings.agent);
            let text = tools::format_rows(&run.columns, &run.rows, false, &limits);
            (text, u64::try_from(run.rows.len()).ok())
        } else {
            (tools::format_write(summary), summary.rows_affected)
        };
        let end = RunEnd {
            status: RunStatus::Ok,
            kind: summary.kind,
            rows,
            partial: false,
            duration: elapsed,
            error: None,
        };
        self.ai_record_run(tab_id, run, end);
        self.ai_reply_pending(tab_id, p, Answer::ok(text, rows, elapsed));
    }

    /// Statement `run_id` failed (or was cancelled after its timeout).
    fn ai_failed(&mut self, tab_id: u64, run_id: u64, error: DbError, elapsed: Duration) {
        let Some(run) = self.ai_run_mut(tab_id, run_id) else {
            return;
        };
        let timed_out = run.timed_out && error == DbError::Cancelled;
        let msg = if timed_out {
            self.ai_timeout_text()
        } else {
            error.localized()
        };
        if matches!(error, DbError::ConnectionLost(_)) {
            // The worker stops: the next call opens another session.
            return self.ai_session_lost(tab_id, msg);
        }
        let Some(p) = self.ai_take_pending(tab_id) else {
            return;
        };
        if let PendingKind::Sql(run) = &p.kind {
            let end = RunEnd {
                status: RunStatus::Error,
                kind: StatementKind::Other,
                rows: None,
                partial: false,
                duration: elapsed,
                error: Some(msg.clone()),
            };
            self.ai_record_run(tab_id, run, end);
        }
        self.ai_reply_pending(tab_id, p, Answer::failed(msg));
    }

    /// Records statement `run` of tab `tab_id`'s agent session.
    fn ai_record_run(&mut self, tab_id: u64, run: &SqlRun, end: RunEnd) {
        let Some(c) = self.ai.convs.get(&tab_id) else {
            return;
        };
        let Some(s) = &c.session else {
            return;
        };
        let entry = self.ai_entry(&c.connection_id, s, run, end);
        self.record(entry);
    }

    /// A metadata answer of tab `tab_id`'s agent session: the cache keeps
    /// it, and the structure tool waiting for it goes on.
    fn ai_metadata(
        &mut self,
        tab_id: u64,
        generation: u64,
        request: MetadataRequest,
        result: Result<MetadataResponse, DbError>,
    ) {
        let waits = self
            .ai_session_mut(tab_id)
            .and_then(|s| s.pending.as_ref())
            .is_some_and(|p| {
                matches!(&p.kind, PendingKind::Metadata(l)
                    if l.request == request && l.generation == generation)
            });
        if !waits {
            return;
        }
        let Some(p) = self.ai_take_pending(tab_id) else {
            return;
        };
        let PendingKind::Metadata(mut load) = p.kind else {
            return;
        };
        let call = Called {
            item: p.item,
            call_id: p.call_id,
            reply: p.reply,
            since: p.since,
        };
        match result {
            Ok(resp) => {
                self.cache.apply(&load.key, generation, resp.clone());
                keep(&mut load.got, resp);
            }
            // Without the foreign keys the table is still described.
            Err(_) if matches!(request, MetadataRequest::ForeignKeys { .. }) => {
                load.got.fks = Some(Vec::new());
            }
            Err(e) => {
                let msg = e.localized();
                if matches!(e, DbError::ConnectionLost(_)) {
                    // The worker stops: the next call opens another session.
                    if let Some(c) = self.ai.convs.get_mut(&tab_id) {
                        if let Some(s) = c.session.take() {
                            s.handle.send(SessionCommand::Close);
                        }
                    }
                }
                return call.answer(self, tab_id, Answer::failed(msg));
            }
        }
        self.ai_structure(tab_id, call, load.input, load.got);
    }

    /// When [`App::ai_poll_timers`] next has something to do: the end of
    /// the time limit of a call some agent session waits for (or of the
    /// grace after cancelling it).
    pub(super) fn ai_next_wakeup(&self) -> Option<Instant> {
        let timeout = self.ai.settings.agent.query_timeout;
        self.ai
            .convs
            .values()
            .filter_map(|c| c.session.as_ref()?.pending.as_ref())
            .map(|p| match &p.kind {
                PendingKind::Sql(run) if run.timed_out => p.since + timeout + CANCEL_GRACE,
                _ => p.since + timeout,
            })
            .min()
    }

    /// With every tick: a statement of the agent past `query_timeout` is
    /// cancelled (and the agent told once the database gave it up, or
    /// [`CANCEL_GRACE`] later, dropping the session); a metadata load past
    /// it fails, dropping the session.
    pub(super) fn ai_poll_timers(&mut self, now: Instant) {
        let timeout = self.ai.settings.agent.query_timeout;
        let mut give_up = Vec::new();
        for (tab_id, c) in &mut self.ai.convs {
            let Some(s) = c.session.as_mut() else {
                continue;
            };
            let Some(p) = s.pending.as_mut() else {
                continue;
            };
            if now.saturating_duration_since(p.since) < timeout {
                continue;
            }
            match &mut p.kind {
                PendingKind::Sql(run) if !run.timed_out => {
                    run.timed_out = true;
                    s.handle.send(SessionCommand::Cancel);
                }
                PendingKind::Sql(_) => {
                    if now.saturating_duration_since(p.since) >= timeout + CANCEL_GRACE {
                        give_up.push((*tab_id, true));
                    }
                }
                PendingKind::Metadata(_) => give_up.push((*tab_id, false)),
            }
        }
        for (tab_id, sql) in give_up {
            let msg = if sql {
                self.ai_timeout_text()
            } else {
                format!(
                    "loading the structure timed out after {} s",
                    timeout.as_secs()
                )
            };
            self.ai_session_lost(tab_id, msg);
        }
    }
}

/// A tool call being answered: where its answer goes.
struct Called {
    item: usize,
    call_id: String,
    reply: ToolReply,
    since: Instant,
}

impl Called {
    /// Answers it now.
    fn answer(self, app: &mut App, tab_id: u64, a: Answer) {
        app.ai_reply(tab_id, self.item, self.call_id, &self.reply, a);
    }

    /// Makes it wait for `kind`.
    fn pending(self, kind: PendingKind) -> PendingCall {
        PendingCall {
            reply: self.reply,
            call_id: self.call_id,
            kind,
            since: self.since,
            item: self.item,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::mpsc::{self, Receiver};

    use sqlx::sqlite::SqliteConnectOptions;
    use sqlx::{ConnectOptions, Connection, Row};
    use tokio::runtime::Runtime;

    use super::*;
    use crate::config::connections::{ConnectionParams, TxDefault};
    use crate::db::types::DriverKind;

    const WAIT: Duration = Duration::from_secs(10);

    /// Passwords in memory only; tunnels that are never used.
    fn ctx() -> ConnectContext {
        let secrets =
            crate::secrets::Secrets::new(Arc::new(crate::secrets::MemorySecretStore::new()));
        let env = crate::ssh::SshEnv::isolated(Path::new("/nonexistent/dbtui-tests"));
        ConnectContext::headless(secrets, crate::ssh::Tunnels::new(env))
    }

    fn sqlite_scalar(rt: &Runtime, path: &Path, sql: &str) -> i64 {
        rt.block_on(async {
            let mut c = SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(true)
                .connect()
                .await
                .unwrap();
            let v: i64 = sqlx::query(sqlx::AssertSqlSafe(sql.to_owned()))
                .fetch_one(&mut c)
                .await
                .unwrap()
                .get(0);
            c.close().await.unwrap();
            v
        })
    }

    /// The next event of run `run_id` that ends it.
    fn run_end(rx: &Receiver<(SessionId, SessionEvent)>, run_id: u64) -> SessionEvent {
        let deadline = Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left).expect("the run's end") {
                (_, ev @ SessionEvent::Done { run_id: r, .. })
                | (_, ev @ SessionEvent::Failed { run_id: r, .. })
                    if r == run_id =>
                {
                    return ev
                }
                (_, SessionEvent::ConnectFailed(e)) => panic!("{e:?}"),
                _ => {}
            }
        }
    }

    /// The database refuses a write sent straight to the agent's
    /// Read-only session, past the guard (design §5.2, second layer).
    #[test]
    fn read_only_holds_even_past_the_guard() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        let rt = Runtime::new().unwrap();
        let before = sqlite_scalar(
            &rt,
            &path,
            "CREATE TABLE pedidos(id INTEGER); INSERT INTO pedidos VALUES (1), (2); \
             SELECT count(*) FROM pedidos",
        );
        assert_eq!(before, 2);
        let cfg = ConnectionConfig {
            id: "t".into(),
            name: "t".into(),
            kind: DriverKind::Sqlite,
            production: false,
            transactions: TxDefault::Default,
            params: ConnectionParams::Sqlite { path: path.clone() },
        };
        let spec = agent_spec(cfg, None, true, ctx(), WAIT);
        assert!(spec.read_only);
        assert_eq!(spec.mode, TxMode::Auto);
        let (tx, rx) = mpsc::channel();
        let handle = spawn_session(rt.handle(), 1, spec, tx);
        for (run_id, sql) in [
            (1, "insert into pedidos values (3)"),
            (2, "delete from pedidos"),
            (3, "create table outra(x integer)"),
        ] {
            handle.send(SessionCommand::Execute {
                run_id,
                statements: vec![sql.into()],
            });
            match run_end(&rx, run_id) {
                SessionEvent::Failed { error, .. } => {
                    assert_ne!(error, DbError::Cancelled, "{sql}");
                }
                other => panic!("{sql} ran: {other:?}"),
            }
        }
        // It still reads.
        handle.send(SessionCommand::Execute {
            run_id: 4,
            statements: vec!["select count(*) from pedidos".into()],
        });
        assert!(matches!(run_end(&rx, 4), SessionEvent::Done { .. }));
        handle.send(SessionCommand::Close);
        assert_eq!(sqlite_scalar(&rt, &path, "select count(*) from pedidos"), 2);
        assert_eq!(
            sqlite_scalar(
                &rt,
                &path,
                "select count(*) from sqlite_master where name = 'outra'"
            ),
            0
        );
    }

    #[test]
    fn names_are_found_exactly_then_ignoring_case() {
        let names = ["Pedidos", "pedidos", "Clientes"];
        let find = |w: &str| find_name(names.iter().copied(), w);
        assert_eq!(find("pedidos"), Some("pedidos"));
        assert_eq!(find("Pedidos"), Some("Pedidos"));
        // Two names differ only in case: ambiguous.
        assert_eq!(find("PEDIDOS"), None);
        assert_eq!(find("clientes"), Some("Clientes"));
        assert_eq!(find("nada"), None);
    }

    #[test]
    fn lookup_asks_again_for_a_list_from_the_cache() {
        let key = MetaKey::new("c", None);
        let mut cache = MetadataCache::default();
        let input = ToolInput::DescribeTable {
            schema: "main".into(),
            table: "nova".into(),
        };
        // Nothing cached: the schemas first.
        assert!(matches!(
            lookup(&cache, &key, &input, &Got::default()),
            Lookup::Need(MetadataRequest::Schemas)
        ));
        cache.apply(
            &key,
            0,
            MetadataResponse::Schemas(vec![SchemaInfo {
                name: "main".into(),
            }]),
        );
        cache.apply(
            &key,
            0,
            MetadataResponse::Tables {
                schema: "main".into(),
                tables: Vec::new(),
            },
        );
        // A table missing from a cached list: the list is loaded again.
        assert!(matches!(
            lookup(&cache, &key, &input, &Got::default()),
            Lookup::Need(MetadataRequest::Tables { .. })
        ));
        // Missing from the list the call loaded: an error.
        let got = Got {
            tables: Some(Vec::new()),
            ..Got::default()
        };
        assert!(matches!(
            lookup(&cache, &key, &input, &got),
            Lookup::Done(Err(e)) if e == "no table main.nova"
        ));
    }
}
