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
//!
//! The tool calls are answered in `calls`; the agent's session, `run_sql`
//! and its time limits live in `session`; the Free mode's transaction and
//! confirmations in `free`; what is different on MongoDB, in `mongo`.

mod calls;
mod free;
mod key;
mod models;
mod mongo;
mod session;

use key::KeyLookup;
use models::{AiEntry, LocalModels, ModelCatalog};
use mongo::{AskedOp, MongoTx, Story};

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use jiff::Timestamp;
use tokio::task::JoinHandle;

use super::keys::Action;
use super::layout::{BottomTab, Focus};
use super::tabs::EditorTab;
use super::tx::AfterTx;
use super::App;
use crate::ai::agent::{spawn_turn, AgentEvent, ConversationId, ToolReply, TurnSpec};
use crate::ai::conversation::{CallNote, CallStatus, Conversation};
use crate::ai::prompt::{system_prompt, PromptContext};
use crate::ai::provider::{DefaultProviders, Provider, ProviderFactory};
use crate::ai::tools::ToolInput;
use crate::ai::types::ProviderError;
use crate::clipboard::CopyResult;
use crate::config::settings::{AiSettings, ProviderKind};
use crate::db::types::{
    Column, ForeignKey, SchemaInfo, StatementKind, TableDetail, TableInfo, TxState, Value,
};
use crate::db::worker::{MetadataRequest, SessionHandle, SessionId};
use crate::db::DbError;
use crate::i18n::{tr, trf, Msg};
use crate::lang::Language;
use crate::metadata::{Catalog, MetaKey, MetadataCache};
use crate::output::RunStatus;
use crate::secrets::Secret;
use crate::session::AiChoice;
use crate::ui::ai_panel::{AiBlocker, AiPanel};
use crate::ui::input_line::{InputOutcome, LineInput};
use crate::ui::modal::{AiBack, AiConfirmKind};
use crate::ui::statusbar::MessageLevel;
use crate::ui::Theme;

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
    /// The API keys from the environment
    /// ([`ProviderKind::key_var`]; never shown).
    env_keys: HashMap<ProviderKind, Secret>,
    /// Where the keyring lookup of each provider's key stands (absent: not
    /// asked yet).
    key_lookups: HashMap<ProviderKind, KeyLookup>,
    /// This provider was just picked: ask for its key if the keyring turns
    /// out to have none.
    ask_key: Option<ProviderKind>,
    /// The key dialog was opened by a question: send it once a key is saved.
    send_after_key: bool,
    /// The `[ai]` settings.
    settings: AiSettings,
    /// The provider and model picked in the list, over `settings`.
    choice: Option<AiChoice>,
    /// OpenRouter's models.
    catalog: ModelCatalog,
    /// The models of each `[ai.providers]` entry that is an Ollama server.
    local: HashMap<String, LocalModels>,
    /// The provider made for the last question, with the entry name and
    /// settings it was made from; reused while they (and the factory and
    /// the key, whose setters clear it) stay the same.
    provider: Option<CachedProvider>,
    /// Whether the panel showed the AI tab after the last event.
    shown: bool,
}

/// A provider kept between questions (see [`AiState::provider`]).
struct CachedProvider {
    /// The entry it was made from.
    entry: AiEntry,
    /// The provider.
    provider: Arc<dyn Provider>,
}

/// The most tables the system prompt lists; with more the agent uses
/// `list_tables`.
const PROMPT_TABLES_MAX: usize = 200;

/// The tables and views (`schema.name`, partitions left out, sorted by
/// schema in search path order, then name) of the search path schemas, when
/// the cache has loaded them all and they are at most
/// [`PROMPT_TABLES_MAX`]; otherwise `None`.
fn prompt_tables(cache: &MetadataCache, key: &MetaKey, cat: &Catalog) -> Option<Vec<String>> {
    let mut names = Vec::new();
    if cat.search_path().is_empty() {
        return None;
    }
    for schema in cat.search_path() {
        let mut own: Vec<&str> = cache
            .tables(key, schema)?
            .iter()
            .filter(|t| t.partition_of.is_none())
            .map(|t| t.name.as_str())
            .collect();
        own.sort_unstable();
        names.extend(own.into_iter().map(|n| format!("{schema}.{n}")));
        if names.len() > PROMPT_TABLES_MAX {
            return None;
        }
    }
    Some(names)
}

/// `note` followed by `add` in the same system turn.
fn add_note(note: Option<String>, add: &str) -> String {
    match note {
        Some(n) if !n.is_empty() => format!("{n}\n\n{add}"),
        _ => add.to_string(),
    }
}

/// How the model is told that its database changed.
fn database_is(name: &str) -> String {
    format!("The current database is now {name}.")
}

/// How the model is told that nobody knows its database.
const DATABASE_UNKNOWN: &str = "The current database is not known any more. Write each table with \
                                its database.";

/// What to tell the model when its database went from `recorded` (the one
/// the prompt, or a note or an answer after it, named) to `now`: only a
/// move from a known database says anything.
fn database_note(recorded: Option<&str>, now: Option<&str>) -> Option<String> {
    let old = recorded?;
    match now {
        Some(db) if db == old => None,
        Some(db) => Some(database_is(db)),
        None => Some("The user switched to the connection's default database.".to_string()),
    }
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
    /// The provider and model it started with, and stays with; `None`
    /// before its first question.
    entry: Option<AiEntry>,
    /// The agent's database session, once a tool needed it.
    session: Option<AgentSession>,
    /// The `run_sql` call waiting for the user's consent
    /// ([`Modal::AiConfirm`](crate::ui::modal::Modal::AiConfirm)).
    confirm: Option<Confirm>,
    /// What became of the agent's transaction (it was lost) that the model
    /// has not heard of yet: the next tool result (or else the next
    /// question) says so.
    tx_note: Option<String>,
    /// The same on MongoDB: what became of the writes of its scripts.
    stories: Vec<Story>,
    /// The system prompt, built once with the conversation's first
    /// question and sent unchanged with every later one (the provider's
    /// prompt cache needs identical bytes). A new conversation builds
    /// another.
    system: Option<String>,
    /// The database the prompt names (or last told the model of): when
    /// the agent's ([`App::ai_database`]) differs, the model is told with
    /// the next tool result or question instead of editing the prompt.
    prompt_db: Option<String>,
    /// The last thing that the model was told of its database is that nobody
    /// knows it ([`DATABASE_UNKNOWN`]).
    told_unknown: bool,
    /// The tab's database ([`chosen_database`]) that the agent's session
    /// last went to: another one is a choice of the user that it has yet to
    /// follow. `None`: it has to go there whatever the name is.
    followed: Option<Option<String>>,
    /// Where the last session was when it closed: the next one opens there,
    /// unless the user chose another database.
    left_in: Option<String>,
}

/// The database that the user chose for `tab`, if any: a choice that its
/// session did not answer yet is one already.
fn chosen_database(tab: &EditorTab) -> Option<&String> {
    tab.use_pending().or(tab.database.as_ref())
}

impl AiConv {
    /// A new conversation about connection `connection_id`, in Read-only
    /// mode.
    fn new(id: ConversationId, connection_id: String) -> AiConv {
        AiConv {
            id,
            connection_id,
            conv: Conversation::new(),
            task: None,
            label: String::new(),
            entry: None,
            session: None,
            confirm: None,
            tx_note: None,
            stories: Vec::new(),
            system: None,
            prompt_db: None,
            told_unknown: false,
            followed: None,
            left_in: None,
        }
    }
}

impl AiConv {
    /// The model hears that nobody knows its database, once.
    fn tell_unknown(&mut self) -> Option<&'static str> {
        self.prompt_db = None;
        let told = std::mem::replace(&mut self.told_unknown, true);
        (!told).then_some(DATABASE_UNKNOWN)
    }

    /// What the model has not heard yet of the agent's transactions, once,
    /// with the result of statement `run` or with anything else.
    fn take_tx_note(&mut self, run: Option<u64>) -> Option<String> {
        let mut said: Vec<String> = self.tx_note.take().into_iter().collect();
        said.extend(mongo::tell(std::mem::take(&mut self.stories), run));
        (!said.is_empty()).then(|| said.join("\n"))
    }
}

/// A `run_sql` call that waits for the user's consent, given in one database.
pub(super) struct Confirm {
    /// The call.
    call: Called,
    /// Why it asks.
    kind: AiConfirmKind,
    /// The statement.
    sql: String,
    /// The database that the session said it is in: the dialog names it, and
    /// the statement runs there or not at all.
    database: Option<String>,
    /// What the dialog says of that database.
    back: Option<AiBack>,
    /// The server did not say the database.
    unread: bool,
}

/// What the user said yes to.
pub(super) struct Approved {
    /// Why it was asked.
    kind: AiConfirmKind,
    /// See [`Confirm::database`].
    database: Option<String>,
    /// See [`Confirm::unread`].
    unread: bool,
}

/// The agent's own database session (design §5.1): same connection as the
/// editor tab, separate from the tab's session.
pub(super) struct AgentSession {
    /// The worker.
    handle: SessionHandle,
    /// Whether it was opened read-only (Read-only mode).
    read_only: bool,
    /// Whether it opened.
    connected: bool,
    /// The database it is in, as it last reported it; until it connects,
    /// the one it was asked to open.
    database: Option<String>,
    /// Nobody knows the database it is in: it was in one, and the server did
    /// not say which one it went to.
    unknown: bool,
    /// How many times it was told to end its transaction and did not answer.
    ending: usize,
    /// The call waiting for it.
    pending: Option<PendingCall>,
    /// Its transaction state, as the worker last reported it (Free mode).
    tx: TxState,
    /// Statements that wrote (rows affected, or DDL) since the last end of
    /// its transaction.
    writes: usize,
    /// The last statement sent was one the user let commit the
    /// transaction ([`AiConfirmKind::ImplicitCommit`]). Not on MongoDB,
    /// where the session reports each commit.
    implicit_commit: bool,
    /// A `Rollback` the app sent itself, for a transaction the server
    /// aborted ([`TxState::Failed`]): its `TxDone` says nothing more.
    discarding: bool,
    /// The transcript item of the statement that started last: the calls after
    /// it did not run, and would where it left the session.
    last_run: Option<usize>,
    /// What only a session on a MongoDB connection keeps.
    mongo: Option<MongoTx>,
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
    /// How many ends of a transaction were sent before it and are not answered
    /// yet: while there is one it did not start, and its time did not either.
    behind: usize,
}

/// What a [`PendingCall`] waits for.
pub(super) enum PendingKind {
    /// The rows of a `run_sql` statement.
    Sql(Box<SqlRun>),
    /// A metadata answer for a structure tool.
    Metadata(Box<MetaLoad>),
    /// Where the session is, to ask the user about a `run_sql` statement.
    Locate(Box<Unasked>),
}

/// A `run_sql` statement that needs the user's consent, not asked for yet.
pub(super) struct Unasked {
    /// The id of the [`SessionCommand::Locate`](crate::db::worker::SessionCommand::Locate).
    id: u64,
    /// Why it asks.
    kind: AiConfirmKind,
    /// The statement.
    sql: String,
    /// See [`Confirm::back`].
    back: Option<AiBack>,
    /// The server did not say where the session is the last time either.
    unread: bool,
}

/// A `run_sql` statement running on the agent's session.
pub(super) struct SqlRun {
    /// The run's id (from the app's run counter).
    run_id: u64,
    /// The statement.
    sql: String,
    /// What the user was asked to let it run, if they were.
    approved: Option<Approved>,
    /// The database it started in (for the history); until it starts, where
    /// the session is.
    database: Option<String>,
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
    /// The operation it waits for the user's yes to run (MongoDB).
    question: Option<AskedOp>,
    /// What it printed, and the replies of its writes (MongoDB).
    log: String,
    /// How long it waited for the answers given so far (MongoDB).
    waited: Duration,
    /// How it failed and after how long, while the end of the transaction
    /// that the user asked for is on its way (MongoDB): the model hears of
    /// both at once.
    failed: Option<(DbError, Duration)>,
    /// It has more rows than the model gets, and the session was asked to
    /// stop reading them (MongoDB): the end of the statement follows.
    enough: bool,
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

    fn failed(note: CallNote) -> Answer {
        Answer {
            content: note.for_model(),
            is_error: true,
            status: CallStatus::Failed(note),
        }
    }

    fn refused(note: CallNote) -> Answer {
        Answer {
            content: note.for_model(),
            is_error: true,
            status: CallStatus::Refused(note),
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

/// The API key `text` holds, if any.
fn usable_key(text: String) -> Option<Secret> {
    let key = Secret::new(text);
    let trimmed = key.expose().trim();
    (!trimmed.is_empty()).then(|| Secret::new(trimmed.to_owned()))
}

impl AiState {
    /// The state at startup: no conversation, the real providers, the key
    /// from the environment.
    pub(super) fn new(settings: AiSettings) -> AiState {
        let env_keys = ProviderKind::ALL
            .into_iter()
            .filter_map(|kind| Some((kind, usable_key(std::env::var(kind.key_var()?).ok()?)?)))
            .collect();
        AiState {
            convs: HashMap::new(),
            factory: Arc::new(DefaultProviders),
            next_conv: 0,
            input: LineInput {
                text: String::new(),
                editing: true,
            },
            env_keys,
            key_lookups: HashMap::new(),
            ask_key: None,
            send_after_key: false,
            settings,
            choice: None,
            catalog: ModelCatalog::default(),
            local: HashMap::new(),
            provider: None,
            shown: false,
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

    /// Sets the Anthropic API key (`None`: no key). At startup it comes
    /// from `ANTHROPIC_API_KEY`.
    pub fn set_ai_env_key(&mut self, key: Option<String>) {
        self.set_ai_env_key_for(ProviderKind::Anthropic, key);
    }

    /// Sets the API key of `kind` (`None`: no key), as its environment
    /// variable does at startup.
    pub fn set_ai_env_key_for(&mut self, kind: ProviderKind, key: Option<String>) {
        match key.and_then(usable_key) {
            Some(key) => self.ai.env_keys.insert(kind, key),
            None => self.ai.env_keys.remove(&kind),
        };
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
    pub(in crate::app) fn ai_blocker(&self) -> Option<AiBlocker> {
        let tab = self.tabs.active();
        let conn = tab
            .connection_id
            .as_deref()
            .and_then(|id| self.store.get(id));
        if conn.is_none() {
            let key = self.bindings.key_hint(Action::ChooseConnection);
            return Some(AiBlocker::NoConnection { key });
        }
        let Some(entry) = self.ai_active_entry() else {
            return Some(AiBlocker::ConfigInvalid {
                name: self.ai.settings.provider.clone(),
            });
        };
        let provider = entry.cfg.kind;
        if !self.ai_has_key(provider) {
            // Not "no key" until the keyring said so.
            return Some(if self.ai_lookup(provider) == KeyLookup::Done {
                AiBlocker::NoKey {
                    provider,
                    key: self.bindings.key_hint(Action::CommandPalette),
                }
            } else {
                AiBlocker::CheckingKey
            });
        }
        if entry.cfg.model.is_empty() {
            return Some(AiBlocker::NoModel);
        }
        None
    }

    /// What the system prompt says about tab `tab_id`'s connection: the
    /// engine and version from the last `Connected` of any session of the
    /// connection (the agent's, the tab's or the metadata worker's; just
    /// the engine of the connection's kind until one connected), the agent's
    /// database, the search path, and the tables when the cache already
    /// holds all of those of the search path schemas and they are few.
    /// Nothing is loaded for it.
    fn ai_prompt_context(&self, tab_id: u64) -> PromptContext {
        let tab = self.tabs.get(tab_id);
        let conn = tab
            .and_then(|t| t.connection_id.as_deref())
            .and_then(|id| self.store.get(id));
        let reported = conn.and_then(|c| self.server_versions.get(&c.id));
        let (database, search_path, tables) = match self.completion_catalog(tab_id) {
            Some((key, path)) => {
                let cat = Catalog::new(&self.cache, &key, path.as_deref());
                let search_path = cat.search_path().to_vec();
                let known = !self.ai_database_unknown(tab_id);
                let database = self
                    .ai_database(tab_id)
                    .or_else(|| key.database.clone())
                    .or_else(|| path.as_ref().and_then(|p| p.first().cloned()))
                    .filter(|_| known);
                let tables = prompt_tables(&self.cache, &key, &cat);
                (database, search_path, tables)
            }
            None => (None, Vec::new(), None),
        };
        PromptContext {
            language: self.language_of(tab_id),
            engine: reported
                .map(|v| v.product)
                .or_else(|| conn.map(|c| c.kind.product()))
                .map_or_else(String::new, |p| p.name().to_string()),
            version: reported.map_or_else(String::new, |v| v.version.clone()),
            database,
            search_path,
            tables,
        }
    }

    /// `Enter` in the AI tab: sends the typed question to the agent,
    /// unless the tab has no connection, no valid `[ai]` setting or no
    /// key, or a question is still being answered (the text stays).
    pub(super) fn ai_send(&mut self) {
        self.focus_ai();
        let question = self.ai.input.text.trim().to_string();
        if question.is_empty() {
            // What the panel says that Enter does.
            match self.ai_blocker() {
                Some(AiBlocker::NoKey { .. }) => self.ai_open_key_dialog(false),
                Some(AiBlocker::NoModel) => self.ai_choose_model(),
                _ => {}
            }
            return;
        }
        match self.ai_blocker() {
            // No key: the keyring is asked (in a task), then the dialog.
            Some(AiBlocker::NoKey { .. } | AiBlocker::CheckingKey) => return self.ai_need_key(),
            // The question waits in the input line.
            Some(AiBlocker::NoModel) => return self.ai_choose_model(),
            Some(b) => {
                self.set_status(b.message(crate::i18n::locale()), MessageLevel::Warning);
                return;
            }
            None => {}
        }
        let tab = self.tabs.active();
        let tab_id = tab.id;
        let Some(conn_id) = tab.connection_id.clone() else {
            return;
        };
        if self.ai_tx_ending(tab_id) {
            // Its agent's transaction ends for a new conversation or
            // Read-only mode: the question waits (the text stays).
            self.refuse_while_busy();
            return;
        }
        if self.ai.convs.get(&tab_id).is_some_and(|c| c.task.is_some()) {
            let key = self.bindings.key_hint(Action::Cancel);
            self.set_status(trf(Msg::AiBusy, &[("key", &key)]), MessageLevel::Warning);
            return;
        }
        let Some((used, provider)) = self.ai_provider() else {
            return;
        };
        // Whether it is a cloud model decides what the notice says.
        let Some(cloud) = self.ai_runs_in_cloud(&used) else {
            self.ai_wait_local(&used);
            return;
        };
        if self.ai_notice_pending(&used.cfg, cloud) {
            // The question stays in the input line while the notice is
            // open (and if it is declined).
            self.ai_ask_notice(used.cfg, cloud, provider.label());
            return;
        }
        let cx = self.ai_prompt_context(tab_id);
        let unknown = self.ai_database_unknown(tab_id);
        let max_steps = self.ai.settings.agent.max_steps;
        self.ai.next_conv += 1;
        let id = self.ai.next_conv;
        let entry = self
            .ai
            .convs
            .entry(tab_id)
            .or_insert_with(|| AiConv::new(id, conn_id));
        entry.id = id;
        entry.label = provider.label();
        entry.entry = Some(used);
        if let Some(said) = entry.take_tx_note(None) {
            entry.conv.note = Some(add_note(entry.conv.note.take(), &said));
        }
        let was = std::mem::replace(&mut entry.conv.language, cx.language);
        if was.sql_dialect().is_some() != cx.language.sql_dialect().is_some() {
            // Of another kind now, a connection has other tools: the prompt
            // follows.
            entry.system = None;
        }
        let system = match &entry.system {
            Some(s) => s.clone(),
            None => {
                let s = system_prompt(&cx);
                entry.prompt_db.clone_from(&cx.database);
                entry.told_unknown = unknown;
                entry.system = Some(s.clone());
                s
            }
        };
        let said = match &cx.database {
            _ if unknown => entry.tell_unknown().map(str::to_string),
            Some(db) if entry.told_unknown => Some(database_is(db)),
            // An unknown database that became known is not a switch (the
            // prompt said "unknown"); the model is told nothing.
            now => database_note(entry.prompt_db.as_deref(), now.as_deref()),
        };
        if let Some(said) = said {
            entry.conv.note = Some(add_note(entry.conv.note.take(), &said));
        }
        entry.told_unknown = unknown || (entry.told_unknown && cx.database.is_none());
        entry.prompt_db = cx.database.clone();
        entry.conv.ask(question);
        let spec = TurnSpec {
            provider,
            system,
            history: entry.conv.turns.clone(),
            max_steps,
            language: cx.language,
        };
        entry.task = Some(spawn_turn(&self.rt, id, spec, self.events.clone()));
        self.ai.input.text.clear();
    }

    /// The provider for a question of the active tab, with the entry it is
    /// for: the cached one while the entry
    /// is the same, else a new one from the factory (`None` without an
    /// entry or a key, which `ai_blocker` reports). Making one is cheap
    /// (the HTTP client is built by its first request, off this thread).
    fn ai_provider(&mut self) -> Option<(AiEntry, Arc<dyn Provider>)> {
        let entry = self.ai_active_entry()?;
        let key = self.ai_key(entry.cfg.kind)?;
        let ai = &mut self.ai;
        if let Some(c) = &ai.provider {
            if c.entry == entry {
                return Some((entry, c.provider.clone()));
            }
        }
        let provider = ai.factory.make(&entry.name, &entry.cfg, key);
        ai.provider = Some(CachedProvider {
            entry: entry.clone(),
            provider: provider.clone(),
        });
        Some((entry, provider))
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
        let mut auth_failed = false;
        match ev {
            AgentEvent::Delta(d) => conv.on_delta(d),
            AgentEvent::Assistant(t) => conv.on_assistant(t),
            AgentEvent::ToolCall { call, reply } => {
                let item = conv.on_call(&call);
                self.ai_locate_call(tab_id, item);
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
                auth_failed = error == ProviderError::Auth;
            }
        }
        if auth_failed {
            // The key was rejected: say where to set another.
            let hint = self.ai_auth_hint();
            self.set_status(hint, MessageLevel::Warning);
        }
    }

    /// `F9` in the AI tab: stops the active tab's question, if one is in
    /// flight; `false` leaves the key to the editor's cancel.
    pub(super) fn ai_cancel(&mut self) -> bool {
        if !self.ai_focused() {
            return false;
        }
        self.ai_cancel_active()
    }

    /// Whether the question line holds text to send (what `AiSend` checks).
    pub(super) fn ai_has_question(&self) -> bool {
        !self.ai.input.text.trim().is_empty()
    }

    /// Whether the active tab's AI is answering (a question is in flight).
    pub(super) fn ai_busy(&self) -> bool {
        self.ai
            .convs
            .get(&self.tabs.active().id)
            .is_some_and(|c| c.task.is_some())
    }

    /// Stops the active tab's question, wherever the focus is; `false`
    /// when none is in flight.
    pub(super) fn ai_cancel_active(&mut self) -> bool {
        let tab_id = self.tabs.active().id;
        let Some(c) = self.ai.convs.get_mut(&tab_id) else {
            return false;
        };
        let Some(task) = c.task.take() else {
            return false;
        };
        task.abort();
        c.conv.cancel();
        // A statement waiting for the user's consent is not asked about.
        c.confirm = None;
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

    /// Starts the active tab's conversation over (in Read-only mode); an
    /// open transaction of its agent is asked about first.
    pub(super) fn ai_new_conversation(&mut self) {
        self.focus_ai();
        let tab_id = self.tabs.active().id;
        if self.ai_tx_open(tab_id) {
            let _ = self.after_tx(tab_id, AfterTx::AiNewConversation);
            return;
        }
        self.ai_drop_conversation(tab_id);
    }

    /// The active tab's conversation, mutable.
    fn ai_conv_mut(&mut self) -> Option<&mut Conversation> {
        let tab_id = self.tabs.active().id;
        self.ai.convs.get_mut(&tab_id).map(|c| &mut c.conv)
    }

    /// Notes where the statement of the call at transcript index `item` of tab
    /// `tab_id`'s conversation would run now.
    fn ai_locate_call(&mut self, tab_id: u64, item: usize) {
        let database = self.ai_database(tab_id);
        if let Some(c) = self.ai.convs.get_mut(&tab_id) {
            c.conv.locate_call(item, database);
        }
    }

    /// The selected call's SQL and its database; otherwise says why there is
    /// none.
    fn ai_selected_sql(&mut self) -> Option<(String, Option<String>)> {
        let call = self
            .ai_conversation()
            .and_then(Conversation::selected_call)
            .map(|c| (c.is_sql, (c.sql_or_name.clone(), c.database.clone())));
        match call {
            None => {
                self.set_status(tr(Msg::AiNoCallSelected), MessageLevel::Warning);
                None
            }
            Some((false, _)) => {
                let not = match self.language_of(self.tabs.active().id) {
                    Language::Sql(_) => Msg::AiCallNotSql,
                    Language::MongoShell => Msg::AiCallNotScript,
                };
                self.set_status(tr(not), MessageLevel::Warning);
                None
            }
            Some((true, call)) => Some(call),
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
        if let Some((sql, _)) = self.ai_selected_sql() {
            if self.clipboard.copy(sql) == CopyResult::TooLargeForTerminal {
                self.set_status(tr(Msg::ClipboardTooLarge), MessageLevel::Warning);
            } else {
                let copied = match self.language_of(self.tabs.active().id) {
                    Language::Sql(_) => Msg::AiCopiedSql,
                    Language::MongoShell => Msg::AiCopiedScript,
                };
                self.set_status(tr(copied), MessageLevel::Info);
            }
        }
    }

    /// `o` on a selected call: opens its SQL in a new console of the same
    /// connection, in the database where it ran (or would have), to run it with
    /// the full grid.
    pub(super) fn ai_open_in_console(&mut self) {
        self.focus_ai();
        let Some((sql, database)) = self.ai_selected_sql() else {
            return;
        };
        let conn = self.tabs.active().connection_id.clone();
        self.tabs.open_console_with(&sql);
        let new = self.tabs.active_mut();
        new.connection_id = conn;
        new.database = database;
        self.focus = Focus::Editor;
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

    /// Bracketed paste in the focused AI tab: `text` goes to the end of
    /// the question line, each line break (`\n`, `\r\n`, `\r`) as a
    /// space, since the line holds one line. A selected call goes back to
    /// typing, as with a typed character.
    pub(super) fn ai_paste(&mut self, text: &str) {
        if let Some(c) = self.ai_conv_mut() {
            c.selected = None;
        }
        let input = &mut self.ai.input;
        input.editing = true;
        let text = text.replace("\r\n", " ");
        input.text.extend(
            text.chars()
                .map(|c| if matches!(c, '\n' | '\r') { ' ' } else { c }),
        );
    }

    /// The AI tab of the active editor tab, ready to draw.
    pub(super) fn ai_panel<'a>(&'a self, focused: bool, theme: &'a Theme) -> AiPanel<'a> {
        let tab = self.tabs.active();
        let conv = self.ai.convs.get(&tab.id);
        let model = match conv.filter(|c| !c.label.is_empty()) {
            Some(c) => c.label.as_str().into(),
            None => self.ai_next_label().into(),
        };
        AiPanel {
            conv: conv.map(|c| &c.conv),
            model,
            show_mode: !self.buttons_on(),
            waiting_confirm: conv.is_some_and(|c| c.confirm.is_some())
                || self.ai_op_question(tab.id).is_some(),
            before_call: conv.and_then(|c| c.session.as_ref()?.before_call()),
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

/// A tool call being answered: where its answer goes.
struct Called {
    item: usize,
    call_id: String,
    reply: ToolReply,
    since: Instant,
}

#[cfg(test)]
mod prompt_note_tests {
    use super::*;
    use crate::ai::conversation::TX_ROLLED_BACK;

    #[test]
    fn a_database_note_needs_a_known_database_that_changed() {
        assert_eq!(database_note(None, Some("app")), None);
        assert_eq!(database_note(None, None), None);
        assert_eq!(database_note(Some("app"), Some("app")), None);
        let said = database_note(Some("app"), Some("other")).unwrap();
        assert!(said.contains("other"), "{said}");
        assert!(database_note(Some("app"), None).is_some());
    }

    #[test]
    fn notes_pile_up_in_order_without_loss() {
        assert_eq!(add_note(None, "a"), "a");
        let n = add_note(Some("kept".into()), TX_ROLLED_BACK);
        assert_eq!(n, format!("kept\n\n{TX_ROLLED_BACK}"));
        let n = add_note(Some(n), "db");
        assert_eq!(n.matches(TX_ROLLED_BACK).count(), 1);
        assert!(n.starts_with("kept") && n.ends_with("db"));
    }
}
