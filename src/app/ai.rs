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
//! The tools are not wired yet: every call is answered "not available".

use std::collections::HashMap;
use std::sync::Arc;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use tokio::task::JoinHandle;

use super::keys::Action;
use super::layout::{BottomTab, Focus};
use super::App;
use crate::ai::agent::{spawn_turn, AgentEvent, ConversationId, TurnSpec};
use crate::ai::conversation::{CallStatus, Conversation};
use crate::ai::prompt::{system_prompt, PromptContext};
use crate::ai::provider::{DefaultProviders, Provider, ProviderFactory};
use crate::ai::types::ToolOutput;
use crate::clipboard::CopyResult;
use crate::config::settings::{AiSettings, ProviderSettings};
use crate::i18n::{tr, trf, Msg};
use crate::secrets::Secret;
use crate::ui::ai_panel::{AiBlocker, AiPanel};
use crate::ui::input_line::{InputOutcome, LineInput};
use crate::ui::statusbar::MessageLevel;
use crate::ui::Theme;

/// What a tool call answers until the tools are wired.
const NOT_AVAILABLE: &str = "not available";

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

    /// Aborts every agent task (the app is closing).
    pub(super) fn shutdown(&mut self) {
        for c in self.convs.values_mut() {
            if let Some(t) = c.task.take() {
                t.abort();
            }
        }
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
        let Some(c) = self
            .ai
            .convs
            .values_mut()
            .find(|c| c.id == id && c.task.is_some())
        else {
            return;
        };
        let conv = &mut c.conv;
        match ev {
            AgentEvent::Delta(d) => conv.on_delta(d),
            AgentEvent::Assistant(t) => conv.on_assistant(t),
            AgentEvent::ToolCall { call, reply } => {
                let i = conv.on_call(&call);
                let out = ToolOutput {
                    call_id: call.id,
                    content: NOT_AVAILABLE.to_string(),
                    is_error: true,
                };
                conv.finish_call(i, CallStatus::Failed(out.content.clone()), String::new());
                reply.send(out);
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
                if let Some(t) = c.task {
                    t.abort();
                }
            }
        }
    }

    /// Starts the active tab's conversation over (in Read-only mode).
    pub(super) fn ai_new_conversation(&mut self) {
        self.focus_ai();
        let tab_id = self.tabs.active().id;
        if let Some(c) = self.ai.convs.remove(&tab_id) {
            if let Some(t) = c.task {
                t.abort();
            }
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
