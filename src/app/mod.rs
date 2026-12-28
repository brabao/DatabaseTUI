//! Application layer: the [`App`] state machine, tabs, layout, focus and keys.
//!
//! [`App`] is driven by [`AppEvent`]s ([`App::handle`]) and drawn with
//! [`App::draw`]; it never blocks and never touches a database itself:
//! statements and metadata go to session workers, history writes to a tokio
//! task, and their answers come back as events.
//!
//! The handlers are split by concern: `exec` (running statements and worker
//! events), `files` (workspace files and saving), `dbpanel` (connections,
//! the Databases tree and its metadata workers), `connect` (connecting from
//! the UI: the connection form's test, saved passwords and the password
//! dialog that redoes the action that needed one), `history` (the history
//! writer task), `persist` (restoring the session and the task that saves
//! it), `plan` (EXPLAIN and its confirmation), `results` (copying and
//! exporting results), `tx` (Commit/Rollback, the transaction mode and
//! closing with a transaction open), `ssh` (the questions SSH tunnels ask
//! the user), `vim` (the glue between the vim engine and the app),
//! `ai` (the AI tab: its conversations and the agent tasks) and `draw`
//! (rendering).

mod ai;
mod buttons;
pub mod completion;
mod connect;
mod dbpanel;
mod docker_scan;
mod draw;
pub mod event;
mod exec;
mod files;
mod format;
mod history;
pub mod keys;
pub mod layout;
mod mouse;
pub mod nav;
mod persist;
mod plan;
mod results;
mod show_js;
pub mod ssh;
mod ssh_preview;
mod status;
pub mod tabs;
pub mod tx;
mod vim;

pub use connect::PendingConnect;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind};
use ratatui::layout::Rect;
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::JoinHandle;

use crate::clipboard::{Clipboard, ClipboardMode, CopyResult, PasteTarget};
use crate::config::connections::ConnectionStore;
use crate::config::file_connections::FileConnections;
use crate::config::settings::{
    CompletionSettings, FormatSettings, Keymap, MongoSettings, Settings,
};
use crate::db::types::ServerVersion;
use crate::db::worker::{RunKind, SessionEvent, SessionId};
use crate::db::ConnectContext;
use crate::editor::vim::VimShared;
use crate::editor::{self, FindOutcome, FindState, KeyOutcome};
use crate::export::Format;
use crate::i18n::{tr, trf, Msg};
use crate::metadata::{MetaKey, MetadataCache};
use crate::output::OutputPanelState;
use crate::paths::AppPaths;
use crate::result::PlanTab;
use crate::secrets::Secrets;
use crate::snippets::SnippetStore;
use crate::ssh::{Prompter, Tunnels};
use crate::ui::db_tree::DbTree;
use crate::ui::files_panel::FilesPanelState;
use crate::ui::modal::{ConnectionFormState, Modal, ModalAction, ModalOutcome, PaletteState};
use crate::ui::statusbar::MessageLevel;
use crate::ui::Theme;
use crate::workspace::{Workspace, WorkspaceError};
use event::AppEvent;
use keys::Action;
use layout::{
    clamp_focus, compute, next_focus, panel_key, BottomTab, Divider, Focus, FocusDir, PanelKey,
    PanelSizes, Visibility,
};

/// Columns a divider moves per resize key press (a row for the others).
const COLS_STEP: i32 = 2;
use tabs::Tabs;

/// A panel's one-line input ([`crate::ui::input_line::LineInput`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PanelLine {
    /// The Output search.
    OutputSearch,
    /// The Files filter.
    FilesFilter,
    /// The Databases filter.
    DbFilter,
    /// The Result grid search.
    GridSearch,
    /// The AI tab's question.
    AiInput,
}

impl PanelLine {
    const ALL: &'static [PanelLine] = &[
        PanelLine::OutputSearch,
        PanelLine::FilesFilter,
        PanelLine::DbFilter,
        PanelLine::GridSearch,
        PanelLine::AiInput,
    ];
}

/// Whether the main loop goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    /// Keep running.
    Continue,
    /// Leave the main loop.
    Quit,
}

/// The whole application state.
pub struct App {
    rt: tokio::runtime::Handle,
    /// Connection passwords (memory, then the OS keyring).
    secrets: Secrets,
    /// The SSH tunnels of every connection the app opens.
    tunnels: Tunnels,
    /// Answers SSH questions; one for the whole app (a shared tunnel asks
    /// through the prompter of whoever started it).
    prompter: Arc<dyn Prompter>,
    /// How long opening a connection may take (`connect_timeout_secs`).
    connect_timeout: Duration,
    /// Cloned into every worker; the forwarder thread wraps its events.
    session_tx: Sender<(SessionId, SessionEvent)>,
    next_session: SessionId,
    next_run: u64,
    theme: Theme,
    /// The effective key bindings (defaults plus `[keys]`).
    bindings: keys::Bindings,
    tabs: Tabs,
    vis: Visibility,
    sizes: PanelSizes,
    focus: Focus,
    modal: Option<Modal>,
    status: Option<(String, MessageLevel)>,
    /// What the background update check last told (kept in the status
    /// bar's right side until the restart).
    update: Option<crate::update::Outcome>,
    clipboard: Clipboard,
    /// Format ranges are copied in from the result grid.
    copy_format: Format,
    /// Whether copies include the header row.
    copy_headers: bool,
    /// Format and header choice of the last export (the dialog's defaults).
    export_format: Format,
    export_headers: bool,
    /// Running export jobs, by job id.
    exports: HashMap<u64, results::RunningExport>,
    next_export: u64,
    /// Where background jobs (exports) report.
    events: Sender<AppEvent>,
    store: ConnectionStore,
    /// `connections.toml` exists but could not be read: never overwrite it.
    store_readonly: bool,
    /// Last connection of each workspace file.
    file_conns: FileConnections,
    /// `file-connections.toml` exists but could not be read: never overwrite it.
    file_conns_readonly: bool,
    tree: DbTree,
    cache: MetadataCache,
    /// The server product and version each connection last reported in
    /// `Connected` (from any of its sessions); the AI prompt names them.
    server_versions: HashMap<String, ServerVersion>,
    /// Metadata worker per connection, or per database of a connection
    /// with a database level (separate from the tabs' workers).
    meta: HashMap<MetaKey, dbpanel::MetaWorker>,
    /// Requests sent to each metadata worker, with the cache generation
    /// they were sent at and who asked, and not answered yet (redone
    /// after a password prompt, or by a worker that replaced a quiet one).
    meta_unanswered: HashMap<MetaKey, Vec<dbpanel::Asked>>,
    /// What completion loads for each key: its search path and schemas.
    completion_loads: HashMap<MetaKey, completion::KeyLoad>,
    /// The snippets offered by completion (built-ins and `snippets.toml`).
    snippets: SnippetStore,
    /// `<config_dir>/snippets.toml`.
    snippets_path: PathBuf,
    /// `snippets.toml` being read on a thread of its own at startup, until
    /// [`App::finish_startup`] takes it.
    snippets_loading: Option<std::thread::JoinHandle<(SnippetStore, Option<String>)>>,
    /// The `[completion]` settings.
    completion_settings: CompletionSettings,
    /// The `[mongodb]` settings, handed to every MongoDB connection.
    mongo_settings: MongoSettings,
    /// The `[format]` settings.
    format_settings: FormatSettings,
    /// The metadata worker the picker's database step started to list
    /// databases, while nothing else uses it: closed once the list came
    /// and the step no longer waits for it.
    picker_meta: Option<MetaKey>,
    workspace: Workspace,
    files: FilesPanelState,
    output: OutputPanelState,
    history: Option<UnboundedSender<history::HistoryCommand>>,
    /// Last key given to a history entry that will be updated later.
    next_entry_key: u64,
    history_task: Option<JoinHandle<()>>,
    /// Commands for the persistence task (`None` after shutdown).
    persist: Option<UnboundedSender<persist::PersistCommand>>,
    persist_task: Option<JoinHandle<()>>,
    /// `<data_dir>/session.toml`.
    session_path: std::path::PathBuf,
    /// Session text last sent to the persistence task (cleared when a write
    /// fails, so the next autosave sends it again).
    last_session: String,
    /// When the session is next saved (if it changed).
    next_autosave: Instant,
    /// `false` when an unusable session file could not be backed up: it is
    /// then never overwritten in this run.
    session_writable: bool,
    /// Whether saving the session failed in this run (quitting then also
    /// asks about dirty consoles).
    persist_failed: bool,
    /// Whether the user quit through the normal flow (drafts are then
    /// cleared on shutdown; otherwise they are kept for recovery).
    clean_quit: bool,
    /// The single-instance lock on `<data_dir>/instance.lock`, held for the
    /// app's lifetime (`None` when another instance has it, or no lock
    /// could be taken).
    _instance_lock: Option<std::fs::File>,
    /// Run the active tab this way once the connection picker closes with
    /// a choice.
    run_after_pick: Option<RunKind>,
    /// The connection form's running test: its id and its task.
    connect_test: Option<(u64, tokio::task::AbortHandle)>,
    /// The form's SSH fields when the running test started.
    connect_test_ssh: Option<String>,
    /// Id of the last connection test started.
    next_connect_test: u64,
    /// The sessions closed with a transaction that may have been open, each
    /// with the connection and the key of the tab it was of: what a script
    /// had saved by then is still said.
    closed_in_tx: HashMap<SessionId, (String, String)>,
    /// Connections whose server was reported older than supported (the
    /// warning shows once per connection per process).
    version_warned: HashSet<String>,
    /// Connections whose server was reported not to be the product they
    /// are marked as (once per connection per process).
    kind_warned: HashSet<String>,
    /// The action waiting for the password dialog (open while this is set).
    pending_connect: Option<PendingConnect>,
    /// Passwords typed in the password dialog for `keyring` connections,
    /// by connection id, with the `Secrets` generation then: written to
    /// the keyring once a connection with them succeeds.
    verify_then_store: HashMap<String, (u64, crate::secrets::Secret)>,
    /// Last known terminal area (for key handling that depends on sizes).
    area: Rect,
    /// The editor's key scheme (from `config.toml`, switched from the
    /// palette for this run only).
    keymap: Keymap,
    /// Vim state shared by every tab (the register, ...).
    vim: VimShared,
    /// The panels' navigation layer (its pending keys).
    nav_keys: nav::NavKeys,
    /// Cells one grid search press looks at.
    search_budget: usize,
    /// The Commit/Rollback a [`Modal::TxClose`] sent: the tab, the action
    /// waiting for it and when it was sent (given up after
    /// [`tx::TX_WAIT`]).
    tx_wait: Option<tx::TxWait>,
    /// The action whose Commit/Rollback succeeded while the user had a
    /// modal open: it goes on (from its tab) once no modal is open.
    tx_resume: Option<(u64, tx::AfterTx)>,
    /// The transactions the action of the open [`Modal::TxClose`] (or of
    /// [`App::tx_wait`] or [`App::tx_resume`]) is about, watched since it was
    /// asked for.
    tx_asked: Vec<tx::AskedTx>,
    /// How many times the status bar was given something to say.
    status_count: u64,
    /// The connection form whose save waits for a transaction to end
    /// (`AfterTx::EditConnection`): it comes back if the save is given up.
    tx_form: Option<ConnectionFormState>,
    /// The statements the open [`Modal::ConfirmDestructive`] or
    /// [`Modal::ConfirmAnalyze`] asks about: its `Enter` runs the tab
    /// again with these accepted.
    confirming_run: Option<Vec<String>>,
    /// The parameter values of the run [`App::confirming_run`] asks about.
    confirming_params: Option<crate::sql::params::BoundParams>,
    /// The part of the statement the run [`App::confirming_run`] asks
    /// about runs, when one was chosen.
    confirming_part: Option<exec::ChosenPart>,
    /// The `[execution]` settings.
    execution: crate::config::settings::ExecutionSettings,
    /// The `[parameters]` settings.
    parameter_settings: crate::config::settings::ParameterSettings,
    /// The value typed last for each parameter label, offered the next time
    /// it is asked (kept only while the app runs: values may be secrets).
    param_memory: HashMap<String, String>,
    /// The resolution of the connection form's SSH fields being made: its
    /// id, the fields it is for and its task (see
    /// [`App::sync_ssh_preview`]).
    ssh_preview: Option<(u64, String, tokio::task::AbortHandle)>,
    /// Id of the last resolution asked for.
    next_ssh_preview: u64,
    /// The `docker` command (a fake one in tests).
    docker: Arc<dyn crate::docker::Runner>,
    /// The connection form's Docker scan being made (see
    /// [`App::sync_docker_scan`]).
    docker_scan: Option<tokio::task::AbortHandle>,
    /// The SSH questions waiting; the first one is shown (plan decision 6).
    ssh_prompts: ssh::PromptQueue,
    /// The dialog an SSH question put aside, with its state: it comes back
    /// once no question is left.
    stashed_modal: Option<Modal>,
    /// How long an SSH dialog ignores input after it becomes visible
    /// ([`ssh::INPUT_GUARD`] unless a test changed it).
    ssh_input_guard: Duration,
    /// Until when the SSH dialog shown ignores keys and pastes (typing
    /// meant for the editor must not answer a question that popped up).
    ssh_input_from: Instant,
    /// Whether the mouse acts (`mouse` in `config.toml`).
    mouse_enabled: bool,
    /// Whether clickable buttons are drawn (`buttons` in `config.toml`);
    /// they also need the mouse, see [`App::buttons_on`].
    buttons: bool,
    /// Which glyphs the UI draws (`icons` in `config.toml`).
    icons: crate::ui::icons::IconSet,
    /// What the last frame drew, for the mouse to find its target.
    hits: crate::ui::hit::HitMap,
    /// The mouse's state between events (the last press, the drag).
    mouse: mouse::MouseState,
    /// The time mouse events happen at, when a test sets one (otherwise
    /// the clock decides what a double click is).
    mouse_clock: Option<Instant>,
    /// The time of the confirmations' silence set by tests; `None` is the
    /// clock.
    op_clock: Option<Instant>,
    /// When the last `y` was pressed, wherever it went: it may still be held
    /// down when an operation asks to be confirmed (see
    /// [`CONFIRM_OP_Y_GRACE`](crate::ui::modal::CONFIRM_OP_Y_GRACE)).
    last_y: Option<Instant>,
    /// The button under the pointer, while there is one (see
    /// [`App::pointer_moved`]).
    hover: Option<mouse::Hover>,
    /// The spinner's frame (an index into `tabs_bar::SPINNER`) and when it
    /// last moved, while something runs.
    spin: (usize, Option<Instant>),
    /// First and last editor tab the tabs bar showed last frame.
    tabs_shown: Option<(usize, usize)>,
    /// Where the last frame drew the editor's text, and for which tab
    /// (the gutter and the scroll are read at event time).
    editor_area: Option<(u64, Rect)>,
    /// Restored file tabs whose file is read only after the first frame
    /// (see [`App::finish_startup`]): tab id and the session's cursor.
    deferred_files: Vec<(u64, editor::Pos)>,
    /// Deferred files that could no longer be read, not reported yet.
    deferred_missing: usize,
    /// The AI tab: conversations, agent tasks and the input line.
    ai: ai::AiState,
}

impl App {
    /// Creates the app: loads connections and the workspace, starts the
    /// history writer and the persistence task on `rt` and restores the
    /// last session (or opens an empty console without connection).
    /// Connections take their passwords from `secrets`, go through
    /// `tunnels` when they have an `ssh` block, and ask the SSH questions
    /// through `prompter`.
    ///
    /// Problems with the history, the session or `connections.toml` are
    /// reported in the status bar instead of failing; only an unusable
    /// workspace is an error. When another instance holds the data
    /// folder's `instance.lock`, the session and drafts are neither
    /// restored nor written in this run (with a warning).
    pub fn new(
        paths: AppPaths,
        settings: Settings,
        secrets: Secrets,
        tunnels: Tunnels,
        prompter: Arc<dyn Prompter>,
        rt: tokio::runtime::Handle,
        events: Sender<AppEvent>,
    ) -> anyhow::Result<App> {
        let (session_tx, session_rx) = mpsc::channel();
        event::spawn_session_forwarder(session_rx, events.clone());

        // Startup problems, all shown at once (see `App::append_status`).
        let mut startup = Vec::new();
        let conn_path = paths.config_dir.join("connections.toml");
        let (store, store_readonly) = match ConnectionStore::load(&conn_path) {
            Ok(s) => (s, false),
            Err(e) => {
                let msg = trf(Msg::ConnectionsLoadFailed, &[("msg", &format!("{e:#}"))]);
                startup.push((msg, MessageLevel::Error));
                (ConnectionStore::empty(conn_path), true)
            }
        };
        let fc_path = paths.data_dir.join("file-connections.toml");
        let (file_conns, file_conns_readonly) = match FileConnections::load(&fc_path) {
            Ok(f) => (f, false),
            Err(e) => {
                let msg = trf(Msg::FileConnectionsInvalid, &[("msg", &format!("{e:#}"))]);
                startup.push((msg, MessageLevel::Warning));
                (FileConnections::empty(fc_path), true)
            }
        };
        let mut tree = DbTree::default();
        tree.set_connections(&store.connections);

        let workspace = Workspace::new(paths.workspace_dir.clone())
            .with_context(|| format!("opening workspace {}", paths.workspace_dir.display()))?;
        let mut files = FilesPanelState::new(workspace.clone());
        if let Err(e) = files.refresh() {
            startup.push((ws_error_text(&e), MessageLevel::Error));
        }

        let (history, history_task) =
            history::spawn(&rt, paths.data_dir.join("history.sqlite"), events.clone());

        // A second instance over the same data folder would overwrite the
        // first one's session and adopt (then delete) its drafts: it runs
        // without persistence instead.
        let (instance_lock, shared) = match persist::lock_instance(&paths.data_dir) {
            persist::InstanceLock::Held(f) => (Some(f), false),
            persist::InstanceLock::Busy => (None, true),
            persist::InstanceLock::Unavailable => (None, false),
        };
        let (persist, persist_task) = if shared {
            (None, None)
        } else {
            let (tx, task) = persist::spawn(&rt, paths.data_dir.clone(), events.clone());
            (Some(tx), Some(task))
        };
        let session_path = paths.data_dir.join(persist::SESSION_FILE);
        let loaded = if shared {
            Ok(None)
        } else {
            crate::session::load(&session_path)
        };

        // Read while the rest starts: the first frame needs no snippet, and
        // `finish_startup` takes them (and their warning) before any event.
        let snippets_path = paths.config_dir.join("snippets.toml");
        let snippets_loading = {
            let path = snippets_path.clone();
            std::thread::Builder::new()
                .name("snippets".into())
                .spawn(move || SnippetStore::load(&path))
        };
        let (snippets_loading, snippets_now) = match snippets_loading {
            Ok(handle) => (Some(handle), None),
            Err(_) => (None, Some(SnippetStore::load(&snippets_path))),
        };

        let (theme, theme_warnings) = Theme::resolve(settings.theme.as_ref(), settings.color_mode);
        let mut config_notices = Vec::new();
        for w in theme_warnings {
            config_notices.push(w.clone());
            startup.push((w, MessageLevel::Warning));
        }

        let (bindings, key_warnings) = keys::Bindings::build(&settings.keys, settings.keymap);
        for w in key_warnings {
            config_notices.push(w.clone());
            startup.push((w, MessageLevel::Warning));
        }
        let mut vim = VimShared::default();
        vim.set_leader_keys(bindings.leader());

        let tabs = Tabs::with_defaults(settings.editor.clone());
        let mut app = App {
            rt,
            secrets,
            tunnels,
            prompter,
            connect_timeout: settings.connect_timeout,
            session_tx,
            next_session: 0,
            next_run: 0,
            theme,
            bindings,
            tabs,
            vis: Visibility::default(),
            sizes: PanelSizes::default(),
            focus: Focus::Editor,
            modal: None,
            status: None,
            update: None,
            clipboard: Clipboard::new(settings.clipboard, events.clone()),
            copy_format: Format::Tsv,
            copy_headers: true,
            export_format: Format::Csv,
            export_headers: true,
            exports: HashMap::new(),
            next_export: 0,
            events: events.clone(),
            store,
            store_readonly,
            file_conns,
            file_conns_readonly,
            tree,
            cache: MetadataCache::default(),
            server_versions: HashMap::new(),
            meta: HashMap::new(),
            meta_unanswered: HashMap::new(),
            completion_loads: HashMap::new(),
            snippets: SnippetStore::builtin_only(),
            snippets_path,
            snippets_loading,
            completion_settings: settings.completion.clone(),
            mongo_settings: settings.mongodb,
            format_settings: settings.format.clone(),
            picker_meta: None,
            workspace,
            files,
            output: OutputPanelState::default(),
            history: Some(history),
            next_entry_key: 0,
            history_task: Some(history_task),
            persist,
            persist_task,
            session_path: session_path.clone(),
            last_session: String::new(),
            next_autosave: Instant::now() + persist::AUTOSAVE_EVERY,
            session_writable: !shared,
            // Consoles are not saved: quitting asks about them.
            persist_failed: shared,
            clean_quit: false,
            _instance_lock: instance_lock,
            run_after_pick: None,
            connect_test: None,
            connect_test_ssh: None,
            next_connect_test: 0,
            closed_in_tx: HashMap::new(),
            version_warned: HashSet::new(),
            kind_warned: HashSet::new(),
            pending_connect: None,
            verify_then_store: HashMap::new(),
            area: Rect::new(0, 0, layout::MIN_WIDTH, layout::MIN_HEIGHT),
            keymap: settings.keymap,
            vim,
            nav_keys: nav::NavKeys::default(),
            search_budget: crate::result::SEARCH_BUDGET,
            tx_wait: None,
            tx_resume: None,
            tx_asked: Vec::new(),
            status_count: 0,
            tx_form: None,
            confirming_run: None,
            confirming_params: None,
            confirming_part: None,
            execution: settings.execution.clone(),
            parameter_settings: settings.parameters.clone(),
            param_memory: HashMap::new(),
            ssh_preview: None,
            next_ssh_preview: 0,
            docker: Arc::new(crate::docker::SystemRunner),
            docker_scan: None,
            ssh_prompts: ssh::PromptQueue::new(),
            stashed_modal: None,
            ssh_input_guard: ssh::INPUT_GUARD,
            ssh_input_from: Instant::now(),
            mouse_enabled: settings.mouse,
            buttons: settings.buttons,
            icons: settings.icons,
            hits: crate::ui::hit::HitMap::default(),
            mouse: mouse::MouseState::default(),
            mouse_clock: None,
            op_clock: None,
            last_y: None,
            hover: None,
            spin: (0, None),
            tabs_shown: None,
            editor_area: None,
            deferred_files: Vec::new(),
            deferred_missing: 0,
            ai: ai::AiState::new(settings.ai.clone()),
        };
        for (msg, level) in startup {
            app.append_status(msg, level);
        }
        // The status bar joins and truncates; Output keeps each one.
        for w in config_notices {
            app.record_notice("", w);
        }
        if let Some(loaded) = snippets_now {
            app.take_snippets(loaded);
        }
        app.restore_session(loaded, &session_path);
        app.sync_idle_tx_modes();
        let active = app.tabs.active().id;
        app.ensure_completion_metadata(active, completion::Trigger::Implicit);
        if shared {
            app.warn(tr(Msg::InstanceLocked).to_string());
        } else {
            app.recover_drafts(&paths.data_dir.join(persist::DRAFTS_DIR));
        }
        Ok(app)
    }

    /// Handles one event and says whether to keep running. Saves the
    /// session when its countdown is over (see [`App::autosave_now`]).
    /// While an SSH question is shown, the events of the app's own flows
    /// (all but keys and new questions) see the dialog it put aside, and
    /// whatever dialog they open waits behind the question.
    pub fn handle(&mut self, ev: AppEvent) -> Control {
        // Every event sees the whole session (`main` does this right after
        // the first frame; this covers any other caller).
        self.finish_startup();
        let before = (self.tabs.active().id, self.focus);
        let panel = (self.focus, self.vis.bottom);
        let ev = App::declined_as_cancelled(ev);
        if mouse::ends_hover(&ev) {
            self.hover = None;
        }
        // Deferred Commit/Rollback actions (`tx_done`) may run while a
        // question is shown; any dialog they open queues behind it.
        let mut control = match ev {
            AppEvent::Input(_) | AppEvent::SshPrompt { .. } => self.on_event(ev),
            ev => self.with_base_modal(|app| app.on_event(ev)),
        };
        if control == Control::Continue {
            control = self.tx_after_event();
        }
        self.sync_idle_tx_modes();
        self.sync_ai();
        self.ai_show_confirm();
        self.ai_prefetch_key();
        self.drop_stale_connect_test();
        self.sync_ssh_preview();
        self.sync_docker_scan();
        self.normal_mode_if_left(before);
        self.stop_unfocused_inputs();
        self.sync_completion();
        if (self.focus, self.vis.bottom) != panel {
            self.nav_keys.reset();
        }
        self.sync_ssh_prompts();
        self.sync_op_question();
        // The picker's database step may have closed (`Esc`).
        self.release_picker_worker(false);
        if self.tabs.active().id != before.0 {
            let active = self.tabs.active().id;
            self.ensure_completion_metadata(active, completion::Trigger::Implicit);
        }
        self.autosave_if_due();
        if self.modal.is_some() {
            self.hover = None;
        }
        control
    }

    fn on_event(&mut self, ev: AppEvent) -> Control {
        // Events of the tasks that may have asked the keyring, and the
        // tick (so the notice never waits for one of those).
        if matches!(
            ev,
            AppEvent::Session(..)
                | AppEvent::ConnectTest { .. }
                | AppEvent::Export(_)
                | AppEvent::Tick
        ) {
            let control = self.on_event_inner(ev);
            self.keyring_notice();
            return control;
        }
        self.on_event_inner(ev)
    }

    fn on_event_inner(&mut self, ev: AppEvent) -> Control {
        match ev {
            AppEvent::Input(e) => return self.on_input(e),
            AppEvent::Session(id, ev) => return self.on_session(id, ev),
            AppEvent::History(e) => self.output.push_front(e),
            AppEvent::HistoryUpdated(e) => self.output.replace(e),
            AppEvent::HistoryLoaded(entries) => self.output.load(entries),
            AppEvent::HistoryError(msg) => self.set_status(
                trf(Msg::HistoryUnavailable, &[("msg", &msg)]),
                MessageLevel::Error,
            ),
            AppEvent::ClipboardText {
                tab_id,
                target,
                text,
            } => {
                let text = text.unwrap_or_else(|| self.clipboard.internal().to_string());
                if let PasteTarget::Vim(req) = target {
                    self.vim_paste(tab_id, &text, &req);
                } else if let Some(tab) = self.tabs.get_mut(tab_id) {
                    match (target, tab.find.as_mut()) {
                        (PasteTarget::Editor, _) => {
                            editor::paste(&mut tab.buffer, &text);
                            self.completion_after_paste(tab_id);
                        }
                        (PasteTarget::FindBar, Some(f)) => f.paste(&text, &mut tab.buffer),
                        // Meant for a bar closed meanwhile: never the text.
                        (PasteTarget::FindBar, None) => {}
                        (PasteTarget::Vim(_), _) => {}
                    }
                }
            }
            AppEvent::Export(e) => self.on_export(e),
            AppEvent::ConnectTest {
                form_id,
                result,
                tunnel,
                ssh_secrets,
            } => self.on_connect_test(form_id, result, tunnel, ssh_secrets),
            AppEvent::SshPreview {
                form_id,
                text_for,
                result,
            } => self.on_ssh_preview(form_id, &text_for, result),
            AppEvent::DockerScan(result) => self.on_docker_scan(result),
            AppEvent::KeyringStoreFailed(e) => self.on_keyring_store_failed(&e),
            AppEvent::SshPrompt { id, request, reply } => self.on_ssh_prompt(id, request, reply),
            AppEvent::Agent(id, ev) => self.on_agent(id, ev),
            AppEvent::AiKeyLoaded(kind, found) => self.on_ai_key_loaded(kind, found),
            AppEvent::AiModelsLoaded(models) => self.on_ai_models_loaded(models),
            AppEvent::AiLocalModelsLoaded(entry, models) => {
                self.on_ai_local_models_loaded(entry, models);
            }
            AppEvent::AiKeyNotSaved(e) => self.on_ai_key_not_saved(&e),
            AppEvent::PersistError(msg) => {
                self.persist_failed = true;
                self.last_session.clear();
                // Unknown which drafts were lost: write them all again
                // (those already on disk are still removed on save/close).
                for t in self.tabs.iter_mut() {
                    t.draft_version = None;
                }
                self.set_status(
                    trf(Msg::SessionSaveFailed, &[("msg", &msg)]),
                    MessageLevel::Error,
                );
            }
            AppEvent::InputClosed(_) => return Control::Quit,
            // `App::handle` checks the awaited Commit/Rollback after every event.
            AppEvent::Update(outcome) => self.on_update(outcome),
            AppEvent::Tick => self.poll_timers(Instant::now()),
        }
        Control::Continue
    }

    /// Sends the final session to the persistence task, stops every worker
    /// (recording the statements they interrupt), cancels every export
    /// (their temporary files are removed), stops the history writer and
    /// the persistence task, and closes the SSH tunnels. Returns those
    /// tasks: they end once everything queued is written and every tunnel
    /// is closed, so the caller should await them (with a bounded wait)
    /// before dropping the runtime.
    pub fn shutdown(mut self) -> Vec<JoinHandle<()>> {
        self.autosave_now();
        self.ai_shutdown();
        self.close_sessions(|_| true);
        for job in self.exports.values() {
            job.handle.cancel();
        }
        for w in self.meta.values() {
            w.handle.send(crate::db::worker::SessionCommand::Close);
        }
        self.history = None;
        if let Some(tx) = self.persist.take() {
            // A quit the user went through leaves no drafts (after the final
            // session); any other exit keeps them for recovery.
            if self.clean_quit {
                let _ = tx.send(persist::PersistCommand::ClearDrafts);
            }
        }
        // Every tunnel closes now (goodbye to the servers, sockets
        // removed); the sessions over them are being closed above.
        let tunnels = self.tunnels.clone();
        let tunnels = self.rt.spawn(async move { tunnels.shutdown().await });
        self.history_task
            .take()
            .into_iter()
            .chain(self.persist_task.take())
            .chain(Some(tunnels))
            .collect()
    }

    /// What the connection of an editor tab needs: the passwords, the tunnels
    /// and the app's prompter. A person is there to answer its questions
    /// (see [`ConnectContext::attended`]); every other connection of the app
    /// uses [`App::unattended_ctx`].
    fn connect_ctx(&self) -> ConnectContext {
        ConnectContext {
            secrets: self.secrets.clone(),
            tunnels: self.tunnels.clone(),
            prompter: self.prompter.clone(),
            progress: None,
            interactive: true,
            attended: true,
            mongo: self.mongo_settings,
        }
    }

    /// What a connection that is not an editor tab's needs (metadata, the AI
    /// agent, exports, connection tests): like [`App::connect_ctx`], but
    /// nobody answers for what it runs.
    fn unattended_ctx(&self) -> ConnectContext {
        ConnectContext {
            attended: false,
            ..self.connect_ctx()
        }
    }

    /// What a load nobody asked for needs: like [`App::unattended_ctx`], but
    /// it never asks for a password or an SSH answer and never opens a
    /// tunnel (see [`ConnectContext::interactive`]).
    fn quiet_ctx(&self) -> ConnectContext {
        ConnectContext {
            interactive: false,
            ..self.unattended_ctx()
        }
    }

    /// The completion metadata loaded so far, for every connection.
    pub fn metadata(&self) -> &MetadataCache {
        &self.cache
    }

    /// The snippets completion offers.
    pub fn snippets(&self) -> &SnippetStore {
        &self.snippets
    }

    /// The `[completion]` settings.
    pub fn completion_settings(&self) -> &CompletionSettings {
        &self.completion_settings
    }

    /// OSC 52 sequences queued by copies since the last call. The main loop
    /// writes them to the terminal after each draw.
    pub fn take_terminal_output(&mut self) -> Vec<String> {
        self.clipboard.take_terminal_output()
    }

    /// Puts the snippets read at startup in place; their warning, if any,
    /// joins the startup messages and the Output panel.
    fn take_snippets(&mut self, (store, warning): (SnippetStore, Option<String>)) {
        self.snippets = store;
        if let Some(w) = warning {
            self.append_status(w.clone(), MessageLevel::Warning);
            self.record_notice("", w);
        }
    }

    /// Shows `msg` at `level`, keeping a message already shown (joined
    /// with ` · `) at the higher of the two severities, so no startup
    /// problem hides another.
    fn append_status(&mut self, msg: String, level: MessageLevel) {
        self.status = Some(match self.status.take() {
            Some((old, old_level)) => (format!("{old} · {msg}"), old_level.max(level)),
            None => (msg, level),
        });
        self.status_count += 1;
    }

    /// Like [`App::append_status`], with `msg` first: the status bar cuts
    /// what does not fit at its end.
    fn prepend_status(&mut self, msg: String, level: MessageLevel) {
        self.status = Some(match self.status.take() {
            Some((old, old_level)) => (format!("{msg} · {old}"), old_level.max(level)),
            None => (msg, level),
        });
        self.status_count += 1;
    }

    /// Shows a startup warning (such as an invalid `config.toml`) in the
    /// status bar, after any startup message already shown.
    pub fn warn(&mut self, msg: String) {
        self.append_status(msg, MessageLevel::Warning);
    }

    /// Sets how copies reach the system clipboard (the internal clipboard's
    /// text is kept).
    pub fn set_clipboard_mode(&mut self, mode: ClipboardMode) {
        self.clipboard.set_mode(mode);
    }

    /// The SSH tunnels the app's sessions lease.
    pub fn tunnels(&self) -> &Tunnels {
        &self.tunnels
    }

    /// The open tabs.
    pub fn tabs(&self) -> &Tabs {
        &self.tabs
    }

    /// State of the Files panel.
    pub fn files(&self) -> &FilesPanelState {
        &self.files
    }

    /// Index of the selected row of the Databases panel.
    pub fn tree_selected_index(&self) -> usize {
        self.tree.selected_index(&self.cache)
    }

    /// The visible rows of the Databases panel.
    pub fn db_tree_rows(&self) -> Vec<crate::ui::db_tree::TreeRow> {
        self.tree.rows(&self.cache)
    }

    /// State of the Output panel.
    pub fn output(&self) -> &OutputPanelState {
        &self.output
    }

    /// The effective key bindings (the defaults with `[keys]` applied).
    pub fn bindings(&self) -> &keys::Bindings {
        &self.bindings
    }

    /// The status-bar message, if any.
    pub fn status_message(&self) -> Option<(&str, MessageLevel)> {
        self.status.as_ref().map(|(m, l)| (m.as_str(), *l))
    }

    /// The open modal, if any.
    pub fn modal(&self) -> Option<&Modal> {
        self.modal.as_ref()
    }

    /// The action waiting for the password dialog, if any.
    pub fn pending_connect(&self) -> Option<&PendingConnect> {
        self.pending_connect.as_ref()
    }

    /// The focused panel.
    pub fn focus(&self) -> Focus {
        self.focus
    }

    /// The sizes of the resizable panels (saved in the session).
    pub fn panel_sizes(&self) -> &PanelSizes {
        &self.sizes
    }

    /// What the last frame drew for the mouse to find (tests look up the
    /// buttons there).
    pub fn hits(&self) -> &crate::ui::hit::HitMap {
        &self.hits
    }

    /// Which panels are shown.
    pub fn visibility(&self) -> &Visibility {
        &self.vis
    }

    fn set_status(&mut self, msg: impl Into<String>, level: MessageLevel) {
        self.status = Some((msg.into(), level));
        self.status_count += 1;
    }

    fn next_session_id(&mut self) -> SessionId {
        self.next_session += 1;
        self.next_session
    }

    /// Sets how long an SSH dialog ignores input once shown (tests).
    #[doc(hidden)]
    pub fn set_ssh_input_guard(&mut self, guard: Duration) {
        self.ssh_input_guard = guard;
    }

    /// Whether clickable buttons are shown: they need the mouse and the
    /// `buttons` setting (the palette's "Show/hide buttons" flips it).
    pub fn buttons_on(&self) -> bool {
        self.mouse_enabled && self.buttons
    }

    /// Whether the terminal should report every pointer movement (mode
    /// 1003): only the buttons' hover needs them.
    pub fn wants_pointer_motion(&self) -> bool {
        self.buttons_on()
    }

    /// The colors.
    pub fn theme(&self) -> &Theme {
        &self.theme
    }

    /// Which glyphs the UI draws (`icons` in `config.toml`).
    pub fn icons(&self) -> crate::ui::icons::IconSet {
        self.icons
    }

    /// Makes mouse events happen at `at` instead of now, so tests decide
    /// what a double click is without waiting; `None` goes back to the
    /// clock.
    #[doc(hidden)]
    pub fn set_mouse_clock(&mut self, at: Option<Instant>) {
        self.mouse_clock = at;
    }

    /// The time set by [`App::set_mouse_clock`] (tests).
    #[doc(hidden)]
    pub fn mouse_clock(&self) -> Option<Instant> {
        self.mouse_clock
    }

    /// Makes the keys and clicks on the confirmation of an operation
    /// ([`Modal::ConfirmOp`]) happen at `at` instead of now, so tests let
    /// time pass without waiting; `None` goes back to the clock.
    #[doc(hidden)]
    pub fn set_op_clock(&mut self, at: Option<Instant>) {
        self.op_clock = at;
    }

    /// Now, for the silence of a [`Modal::ConfirmOp`] (see
    /// [`App::set_op_clock`]).
    #[doc(hidden)]
    pub fn op_now(&self) -> Instant {
        self.op_clock.unwrap_or_else(Instant::now)
    }

    /// Ends the input guard of the SSH dialog shown now (tests).
    #[doc(hidden)]
    pub fn expire_ssh_input_guard(&mut self) {
        self.ssh_input_from = Instant::now();
    }

    fn on_input(&mut self, e: Event) -> Control {
        // The dialog open sees it only after this event
        // (`sync_op_question`), so a `y` never holds itself back.
        if matches!(&e, Event::Key(k) if k.kind != KeyEventKind::Release
            && matches!(k.code, KeyCode::Char('y' | 'Y')))
        {
            self.last_y = Some(self.op_now());
        }
        if matches!(e, Event::Key(_) | Event::Paste(_))
            && self.ssh_dialog_shown()
            && Instant::now() < self.ssh_input_from
        {
            return Control::Continue;
        }
        match e {
            Event::Key(k) if k.kind == KeyEventKind::Release => Control::Continue,
            Event::Key(k) => {
                self.status = None;
                self.on_key(k)
            }
            Event::Paste(text) => {
                self.status = None;
                let now = self.op_now();
                if let Some(m) = self.modal.as_mut() {
                    m.paste(&text);
                    m.restart_silence(now);
                } else if self.focus == Focus::Editor {
                    let tab = self.tabs.active_mut();
                    let tab_id = tab.id;
                    match tab.find.as_mut() {
                        Some(f) => f.paste(&text, &mut tab.buffer),
                        None if self.keymap == Keymap::Vim => {
                            tab.vim.paste_text(&mut tab.buffer, &text)
                        }
                        None => editor::paste(&mut tab.buffer, &text),
                    }
                    self.completion_after_paste(tab_id);
                } else if self.ai_focused() {
                    self.ai_paste(&text);
                }
                Control::Continue
            }
            Event::Resize(w, h) => {
                self.area = Rect::new(0, 0, w, h);
                Control::Continue
            }
            Event::Mouse(m) => self.on_mouse(m),
            _ => Control::Continue,
        }
    }

    /// A key: the completion list and the snippet session take it first
    /// (see the `completion` module), then the dialogs, the panels' inputs,
    /// the action table and the focused panel or editor.
    fn on_key(&mut self, k: KeyEvent) -> Control {
        let watch = self.completion_watch();
        if watch.is_some() && self.completion_key(&k) {
            return Control::Continue;
        }
        let control = self.route_key(k);
        if let Some(w) = watch {
            self.completion_after_key(&k, w);
        }
        control
    }

    /// What decides which bindings are active for the next key.
    fn key_context(&self) -> keys::KeyContext {
        keys::KeyContext {
            focus: self.focus,
            bottom: self.vis.bottom,
            vim: self.keymap == Keymap::Vim,
            plan: self.shows_plan(),
        }
    }

    fn route_key(&mut self, k: KeyEvent) -> Control {
        // `F9` while an SSH question of the active tab's connection is
        // shown gives that connection up (the question then closes, unless
        // another connection still waits for it). Any other question
        // ignores it (`Esc` declines). While the active tab's script waits
        // for a yes, `F9` cancels it, as when it runs; while its agent's
        // does, the agent's question.
        let asks = self.modal.as_ref().is_some_and(Modal::asks_about_op);
        if self.ssh_question_of_active_tab() || asks {
            let cx = self.key_context();
            if self.bindings.action_for(&k, cx) == Some(Action::Cancel) {
                self.nav_keys.reset();
                if matches!(self.modal, Some(Modal::AiConfirm { .. })) {
                    self.ai_cancel_active();
                } else {
                    self.with_base_modal(App::cancel);
                }
                return Control::Continue;
            }
        }
        let now = self.op_now();
        if let Some(m) = self.modal.as_mut() {
            self.nav_keys.reset();
            if matches!(m, Modal::Help { .. })
                && k.kind != KeyEventKind::Release
                && self.bindings.is_bound(Action::Help, &k)
            {
                return self.on_modal_outcome(crate::ui::modal::ModalOutcome::Close);
            }
            let outcome = m.handle_key_at(k, self.store.connections.len(), now);
            if let Modal::Help { scroll, vim } = m {
                *scroll = (*scroll).min(crate::ui::modal::help_max_scroll(
                    self.area,
                    *vim,
                    &self.bindings,
                ));
            }
            m.clamp_confirm_op(self.area);
            return self.on_modal_outcome(outcome);
        }
        // The input line of the focused panel takes its keys before the
        // table while it is being edited.
        if self.panel_input_key(&k) {
            self.nav_keys.reset();
            return Control::Continue;
        }
        // An applied tree filter or grid search goes away with `Esc`, before `Esc` does
        // anything else (leaving the panel with the standard keymap).
        if self.clear_applied_filter(&k) {
            self.nav_keys.reset();
            return Control::Continue;
        }
        // So does the editor's find bar, leaving the keys it does not use.
        if self.focus == Focus::Editor && self.find_key(k) {
            return Control::Continue;
        }
        // Then the vim command line (`:` `/` `?`) while open, leaving F
        // keys and the chords it does not use to the table.
        let cmdline = self.focus == Focus::Editor && self.vim_cmdline_open();
        if cmdline {
            if let Some(c) = self.vim_key(k) {
                return c;
            }
        }
        // Then the action table: every global shortcut works in any vim
        // mode or pending state, insert included.
        let cx = self.key_context();
        if let Some(a) = self.bindings.action_for(&k, cx) {
            self.nav_keys.reset();
            return self.dispatch(a);
        }
        match self.focus {
            // The command line already said it has no use for the key.
            Focus::Editor if cmdline => {}
            Focus::Editor if self.keymap == Keymap::Vim => {
                return self.vim_key(k).unwrap_or(Control::Continue);
            }
            Focus::Editor => self.editor_key(k),
            Focus::Files | Focus::Databases | Focus::Bottom => self.panel_nav_key(&k),
        }
        Control::Continue
    }

    /// The input line of the focused panel, if it has one. The only place
    /// that says which panel owns which line.
    fn focused_line(&self) -> Option<PanelLine> {
        match (self.focus, self.vis.bottom) {
            (Focus::Bottom, Some(BottomTab::Output)) => Some(PanelLine::OutputSearch),
            (Focus::Bottom, Some(BottomTab::Result)) => Some(PanelLine::GridSearch),
            (Focus::Bottom, Some(BottomTab::Ai)) => Some(PanelLine::AiInput),
            (Focus::Files, _) => Some(PanelLine::FilesFilter),
            (Focus::Databases, _) => Some(PanelLine::DbFilter),
            _ => None,
        }
    }

    /// `Esc` in Files or Databases with a filter applied (not being edited):
    /// clears it; `true` when it did.
    fn clear_applied_filter(&mut self, k: &KeyEvent) -> bool {
        if k.code != KeyCode::Esc || !k.modifiers.is_empty() {
            return false;
        }
        match self.focus {
            Focus::Files if self.files.filter.is_some() => self.files.clear_filter(),
            Focus::Databases if self.tree.filter.is_some() => self.tree.clear_filter(),
            Focus::Bottom => return self.clear_grid_search(),
            _ => return false,
        }
        true
    }

    /// Gives `k` to the input line of the focused panel while it is being
    /// edited; `true` when the line used it.
    fn panel_input_key(&mut self, k: &KeyEvent) -> bool {
        match self.focused_line() {
            Some(PanelLine::OutputSearch) => self.output.search_key(k),
            Some(PanelLine::FilesFilter) => self.files.filter_key(k),
            Some(PanelLine::DbFilter) => self.tree.filter_key(k, &self.cache),
            Some(PanelLine::GridSearch) => self.grid_search_key(k),
            Some(PanelLine::AiInput) => self.ai_input_key(k),
            None => false,
        }
    }

    /// Whether the focused panel's input line is being edited.
    fn panel_input_editing(&self) -> bool {
        match self.focused_line() {
            Some(PanelLine::OutputSearch) => self.output.searching(),
            Some(PanelLine::FilesFilter) => self.files.filtering(),
            Some(PanelLine::DbFilter) => self.tree.filtering(),
            Some(PanelLine::GridSearch) => self.grid_searching(),
            Some(PanelLine::AiInput) => self.ai_typing(),
            None => false,
        }
    }

    /// Ends the editing of the input lines of panels without focus (their
    /// text stays as the panel's filter).
    fn stop_unfocused_inputs(&mut self) {
        let focused = self.focused_line();
        for line in PanelLine::ALL {
            if focused == Some(*line) {
                continue;
            }
            match line {
                PanelLine::OutputSearch => self.output.stop_search(),
                PanelLine::FilesFilter => self.files.stop_filter(),
                PanelLine::DbFilter => self.tree.stop_filter(),
                PanelLine::GridSearch => {
                    for tab in self.tabs.iter_mut() {
                        tab.results.stop_search();
                    }
                }
                // Its text stays for when the tab is back.
                PanelLine::AiInput => {}
            }
        }
    }

    /// The navigation layer of the focused panel: keys become moves of its
    /// selection.
    /// With vim, the grid's visual keys come after it: what it does not
    /// read, and `Esc` with nothing pending.
    fn panel_nav_key(&mut self, k: &KeyEvent) {
        let vim = self.keymap == Keymap::Vim;
        let pending = !self.nav_keys.pending().is_empty();
        match self.nav_keys.translate(k, vim) {
            nav::NavStep::Nav(n) => self.panel_nav(n),
            nav::NavStep::None if vim => self.grid_visual_key(k),
            nav::NavStep::Cancelled if vim && !pending => self.grid_visual_key(k),
            _ => {}
        }
    }

    /// Applies `n` to the focused panel.
    fn panel_nav(&mut self, n: nav::NavInput) {
        let rects = compute(self.area, &self.vis, &self.sizes);
        // Rows inside a panel's borders.
        let inner = |r: Option<Rect>| usize::from(r.unwrap_or_default().height.saturating_sub(2));
        match (self.focus, self.vis.bottom) {
            (Focus::Files, _) => {
                let action = self.files.nav(n, inner(rects.files));
                self.files_action(action);
            }
            (Focus::Databases, _) => {
                let action = self.tree.nav(n, &self.cache, inner(rects.databases));
                self.tree_action(action);
            }
            (Focus::Bottom, Some(BottomTab::Result)) => self.grid_nav(n),
            (Focus::Bottom, Some(BottomTab::Output)) => {
                let search = usize::from(self.output.searching());
                let page = inner(rects.bottom).saturating_sub(search);
                self.output.nav(n, page);
            }
            (Focus::Bottom, Some(BottomTab::Ai)) => {
                let page = inner(rects.bottom).saturating_sub(3).max(1);
                match n.nav {
                    nav::Nav::Up => self.ai_scroll(true, n.count),
                    nav::Nav::Down => self.ai_scroll(false, n.count),
                    nav::Nav::PageUp => self.ai_scroll(true, page),
                    nav::Nav::PageDown => self.ai_scroll(false, page),
                    nav::Nav::HalfPageUp => self.ai_scroll(true, page / 2),
                    nav::Nav::HalfPageDown => self.ai_scroll(false, page / 2),
                    nav::Nav::Home | nav::Nav::Top | nav::Nav::FirstRow => {
                        self.ai_scroll(true, usize::MAX)
                    }
                    nav::Nav::End | nav::Nav::Bottom | nav::Nav::LastRow => {
                        self.ai_scroll(false, usize::MAX)
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// Performs `a`, the action a shortcut resolved to.
    fn dispatch(&mut self, a: Action) -> Control {
        if self.grid_only_in_text(a) {
            return Control::Continue;
        }
        match a {
            Action::Run => self.execute(),
            Action::Explain => self.explain(false),
            Action::ExplainAnalyze => self.explain(true),
            Action::Format => self.format_active(None),
            Action::Cancel => {
                if !self.ai_cancel() {
                    self.cancel();
                }
            }
            Action::Commit => self.tx_command(true),
            Action::Rollback => self.tx_command(false),
            Action::ChooseConnection => self.open_picker(None),
            Action::NewConsole => {
                self.tabs.open_console();
                self.focus = Focus::Editor;
            }
            Action::CloseTab => self.request_close_tab(),
            Action::NextTab => self.tabs.next(),
            Action::PrevTab => self.tabs.prev(),
            Action::Save => self.save_active(),
            Action::Quit => return self.request_quit(),
            Action::Help => {
                self.modal = Some(Modal::Help {
                    scroll: 0,
                    vim: self.keymap == Keymap::Vim,
                })
            }
            Action::ToggleFiles => self.panel(PanelKey::Files),
            Action::ToggleDatabases => self.panel(PanelKey::Databases),
            Action::ToggleResult => self.panel(PanelKey::Bottom(BottomTab::Result)),
            Action::ToggleOutput => self.panel(PanelKey::Bottom(BottomTab::Output)),
            Action::ToggleAi => self.panel(PanelKey::Bottom(BottomTab::Ai)),
            Action::Fullscreen => self.toggle(|v| v.toggle_fullscreen()),
            Action::FocusNext => self.move_focus(FocusDir::Next),
            Action::FocusPrev => self.move_focus(FocusDir::Prev),
            Action::FocusLeft => self.move_focus(FocusDir::Left),
            Action::FocusRight => self.move_focus(FocusDir::Right),
            Action::FocusUp => self.move_focus(FocusDir::Up),
            Action::FocusDown => self.move_focus(FocusDir::Down),
            Action::ResizeLeft => self.resize(Divider::Left, -COLS_STEP),
            Action::ResizeRight => self.resize(Divider::Left, COLS_STEP),
            Action::ResizeUp => match self.focus {
                Focus::Files | Focus::Databases => self.resize(Divider::Files, -1),
                Focus::Editor | Focus::Bottom => self.resize(Divider::Bottom, 1),
            },
            Action::ResizeDown => match self.focus {
                Focus::Files | Focus::Databases => self.resize(Divider::Files, 1),
                Focus::Editor | Focus::Bottom => self.resize(Divider::Bottom, -1),
            },
            Action::ResetLayout => self.sizes = PanelSizes::default(),
            Action::BackToEditor => self.focus = Focus::Editor,
            Action::OutputFilter => self.output_filter(),
            Action::OutputSearch => self.output.begin_search(),
            Action::OutputGoToError => self.output_go_to_error(),
            Action::OutputReopen => self.output_reopen(),
            Action::OutputViewSql => self.output_view_sql(),
            Action::OutputCopySql => self.output_copy_sql(),
            Action::ViewCell => self.view_cell(),
            Action::PrevResultTab => self.prev_result_tab(),
            Action::NextResultTab => self.next_result_tab(),
            Action::CopySelection => {
                self.copy_selection();
                // As vim's `y`: the copy ends visual mode.
                if let Some(t) = self.tabs.active_mut().results.active_mut() {
                    t.grid.leave_visual();
                }
            }
            Action::CopyAs => self.open_copy_as(),
            Action::ExportResult => self.open_export(),
            Action::ResultSelectAll => self.select_all(),
            Action::ResultSelectColumn => self.select_column(),
            Action::ResultSearch => self.grid_search_begin(),
            Action::ResultNextMatch => self.grid_find(true),
            Action::ResultPrevMatch => self.grid_find(false),
            Action::ResultText => self.toggle_result_text(),
            Action::PlanToggle => self.plan_edit(PlanTab::toggle),
            Action::PlanCollapse => self.plan_edit(PlanTab::collapse),
            Action::PlanExpand => self.plan_edit(PlanTab::expand),
            Action::PlanDetails => self.plan_details(),
            Action::PlanRaw => self.plan_edit(PlanTab::toggle_raw),
            Action::PlanCopyRaw => self.plan_copy_raw(),
            Action::FilesOpen
            | Action::FilesNewFile
            | Action::FilesNewFolder
            | Action::FilesRename
            | Action::FilesDelete => self.files_command(a),
            Action::TreeFilter => self.tree_filter(),
            // From the editor (the palette), the active tab's metadata,
            // without touching the tree; in the tree, the selected node's.
            Action::DbReload
                if self.focus != Focus::Databases
                    && self.completion_catalog(self.tabs.active().id).is_some() =>
            {
                self.reload_editor_metadata()
            }
            Action::DbToggle
            | Action::DbNewConnection
            | Action::DbEditConnection
            | Action::DbDeleteConnection
            | Action::DbNewConsole
            | Action::DbReload => self.tree_command(a),
            Action::CommandPalette => {
                let lang = self.language_of(self.tabs.active().id);
                self.modal = Some(Modal::Palette(PaletteState::on(lang)));
            }
            Action::Find => self.open_find(false),
            Action::Replace => self.open_find(true),
            Action::ToggleKeymap => self.toggle_keymap(),
            Action::ToggleButtons => {
                self.buttons = !self.buttons;
                // Without the mouse there is nothing to click: say so.
                let (msg, level) = match (self.buttons, self.mouse_enabled) {
                    (true, true) => (Msg::ButtonsOn, MessageLevel::Info),
                    (true, false) => (Msg::ButtonsNeedMouse, MessageLevel::Warning),
                    (false, _) => (Msg::ButtonsOff, MessageLevel::Info),
                };
                self.set_status(tr(msg), level);
            }
            Action::ToggleTxMode => self.toggle_tx_mode(),
            Action::ReloadSnippets => self.reload_snippets(),
            Action::ShowJavaScript => self.show_javascript(),
            Action::AiSend => self.ai_send(),
            Action::AiNewConversation => self.ai_new_conversation(),
            Action::AiToggleMode => self.ai_toggle_mode(),
            Action::AiSetKey => self.ai_set_key(),
            Action::AiChooseModel => self.ai_choose_model(),
            Action::AiExpandCall => self.ai_expand_call(),
            Action::AiCopySql => self.ai_copy_sql(),
            Action::AiOpenInConsole => self.ai_open_in_console(),
        }
        Control::Continue
    }

    /// `F1`–`F4` / `Alt+1`–`Alt+5`: show and focus, focus, or hide.
    fn panel(&mut self, p: PanelKey) {
        self.focus = panel_key(&mut self.vis, self.focus, p);
    }

    /// Shows and focuses the Files or Databases panel (a panel action run
    /// from the palette acts there).
    fn focus_side_panel(&mut self, target: Focus) {
        let p = match target {
            Focus::Databases => PanelKey::Databases,
            _ => PanelKey::Files,
        };
        if self.focus != target {
            self.panel(p);
        }
    }

    fn toggle(&mut self, f: impl FnOnce(&mut Visibility)) {
        f(&mut self.vis);
        self.focus = clamp_focus(self.focus, &self.vis);
    }

    /// Moves a divider by `delta` cells (see [`PanelSizes::nudge`]).
    fn resize(&mut self, d: Divider, delta: i32) {
        self.sizes.nudge(d, delta, self.area, &self.vis);
    }

    fn move_focus(&mut self, dir: FocusDir) {
        self.focus = next_focus(self.focus, &self.vis, dir);
    }

    /// `Ctrl+F` / `Ctrl+H`: focuses the editor and opens its find bar, or
    /// reopens it in the requested mode keeping the options and the
    /// replacement. A single-line selection becomes the query, unless it is
    /// the open bar's current match.
    fn open_find(&mut self, replace: bool) {
        self.focus = Focus::Editor;
        let tab = self.tabs.active_mut();
        let selection = tab
            .buffer
            .selected_text()
            .filter(|s| !s.is_empty() && !s.contains('\n'));
        let mut old = tab.find.take();
        if let Some(o) = old.as_mut() {
            o.refresh(&tab.buffer);
        }
        let initial = match (&selection, &old) {
            // The selection is the bar's own current match: keep the query.
            (_, Some(o)) if o.current.is_some() => o.query.pattern.clone(),
            (Some(s), Some(o)) if o.query.regex => regex::escape(s),
            (Some(s), _) => s.clone(),
            (None, Some(o)) => o.query.pattern.clone(),
            (None, None) => String::new(),
        };
        let mut st = FindState::new(replace, &initial);
        if let Some(o) = old {
            st.query.case_sensitive = o.query.case_sensitive;
            st.query.whole_word = o.query.whole_word;
            st.query.regex = o.query.regex;
            st.replace = o.replace;
        }
        st.refresh(&tab.buffer);
        tab.find = Some(st);
    }

    /// Gives `k` to the active tab's find bar, if open; `true` when the bar
    /// used it.
    fn find_key(&mut self, k: KeyEvent) -> bool {
        let tab = self.tabs.active_mut();
        let Some(find) = tab.find.as_mut() else {
            return false;
        };
        let outcome = find.handle_key(k, &mut tab.buffer);
        if matches!(outcome, FindOutcome::NotHandled) {
            return false;
        }
        self.apply_find_outcome(outcome);
        true
    }

    /// What the active tab's find bar asked for: closing, the replaced
    /// count, the clipboard.
    fn apply_find_outcome(&mut self, outcome: FindOutcome) {
        let tab = self.tabs.active_mut();
        match outcome {
            FindOutcome::NotHandled | FindOutcome::Handled => {}
            FindOutcome::Close => tab.find = None,
            FindOutcome::ReplacedAll(n) => {
                self.set_status(trf(Msg::ReplacedCount, &[("n", &n)]), MessageLevel::Info);
            }
            FindOutcome::Copied(text) => {
                if self.clipboard.copy(text) == CopyResult::TooLargeForTerminal {
                    self.set_status(tr(Msg::ClipboardTooLarge), MessageLevel::Warning);
                }
            }
            FindOutcome::PasteRequested => {
                let tab_id = tab.id;
                if let Some(text) = self.clipboard.request_paste(tab_id, PasteTarget::FindBar) {
                    let tab = self.tabs.active_mut();
                    if let Some(f) = tab.find.as_mut() {
                        f.paste(&text, &mut tab.buffer);
                    }
                }
            }
        }
    }

    /// Text lines visible in the editor (at least one): its height without
    /// the borders and the find bar.
    fn editor_page(&self) -> usize {
        let bar = self
            .tabs
            .active()
            .find
            .as_ref()
            .map_or(0, crate::ui::find_bar::FindBar::height)
            + u16::from(self.vim_cmdline_open());
        usize::from(
            compute(self.area, &self.vis, &self.sizes)
                .editor
                .height
                .saturating_sub(2 + bar),
        )
        .max(1)
    }

    fn editor_key(&mut self, k: KeyEvent) {
        let page = self.editor_page();
        let tab = self.tabs.active_mut();
        let tab_id = tab.id;
        match editor::handle_key(&mut tab.buffer, k, page) {
            KeyOutcome::NotHandled if k.code == KeyCode::Esc => tab.buffer.clear_selection(),
            KeyOutcome::Copied(text) => {
                if self.clipboard.copy(text) == CopyResult::TooLargeForTerminal {
                    self.set_status(tr(Msg::ClipboardTooLarge), MessageLevel::Warning);
                }
            }
            KeyOutcome::PasteRequested => {
                if let Some(text) = self.clipboard.request_paste(tab_id, PasteTarget::Editor) {
                    editor::paste(&mut self.tabs.active_mut().buffer, &text);
                }
            }
            _ => {}
        }
    }

    fn on_modal_outcome(&mut self, outcome: ModalOutcome) -> Control {
        match outcome {
            ModalOutcome::Stay => {}
            ModalOutcome::Close if matches!(self.modal, Some(Modal::Password { .. })) => {
                self.cancel_password();
            }
            ModalOutcome::Close if matches!(&self.modal, Some(Modal::Export(st)) if st.connecting.is_some()) =>
            {
                self.cancel_connecting_export();
            }
            ModalOutcome::Close if matches!(self.modal, Some(Modal::DatabasePicker { .. })) => {
                self.database_picker_back();
            }
            ModalOutcome::Close if matches!(self.modal, Some(Modal::TxClose { .. })) => {
                self.tx_close_cancelled();
            }
            ModalOutcome::Close
                if matches!(
                    self.modal,
                    Some(Modal::ConfirmDestructive { .. } | Modal::ConfirmAnalyze { .. })
                ) =>
            {
                self.modal = None;
                self.confirming_run = None;
                self.confirming_params = None;
                self.confirming_part = None;
                self.set_status(tr(Msg::RunCancelledByUser), MessageLevel::Warning);
            }
            ModalOutcome::Close
                if matches!(self.modal, Some(Modal::Params(_) | Modal::RunPart(_))) =>
            {
                self.modal = None;
                self.set_status(tr(Msg::RunCancelledByUser), MessageLevel::Warning);
            }
            ModalOutcome::RunWithParams => self.run_with_params(),
            ModalOutcome::RunPart => self.run_part(),
            ModalOutcome::Close if matches!(self.modal, Some(Modal::AiConfirm { .. })) => {
                self.ai_confirm_answered(false);
            }
            ModalOutcome::Close if matches!(self.modal, Some(Modal::AiNotice { .. })) => {
                self.ai_notice_declined();
            }
            ModalOutcome::AiApprove => self.ai_confirm_answered(true),
            ModalOutcome::AiKeySave => self.ai_key_save(),
            ModalOutcome::AiKeyDelete => self.ai_key_delete(),
            ModalOutcome::AiNoticeAccept => self.ai_notice_accepted(),
            ModalOutcome::AiModelPicked => self.ai_model_picked(),
            ModalOutcome::TxCommit => return self.tx_close_chosen(true),
            ModalOutcome::TxRollback => return self.tx_close_chosen(false),
            ModalOutcome::Close => {
                self.modal = None;
                self.run_after_pick = None;
            }
            ModalOutcome::SubmitPassword => self.submit_password(),
            ModalOutcome::OpAnswer(allow) => self.answer_op_question(allow),
            ModalOutcome::SshTrust => self.answer_ssh_prompt(ssh::SshChoice::Trust),
            ModalOutcome::SshSubmit => self.answer_ssh_prompt(ssh::SshChoice::Submit),
            ModalOutcome::SshDecline => self.answer_ssh_prompt(ssh::SshChoice::Decline),
            ModalOutcome::Confirmed(action) => {
                self.modal = None;
                match action {
                    ModalAction::Quit => {
                        self.clean_quit = true;
                        return Control::Quit;
                    }
                    ModalAction::CloseTab(id) => self.close_tab(id),
                    ModalAction::DeleteFile(path) => self.delete_path(&path),
                    ModalAction::DeleteConnection(id) => {
                        let origin = self.tabs.active().id;
                        return self.after_tx(origin, tx::AfterTx::DeleteConnection(id));
                    }
                    ModalAction::Export(req) => self.start_export(req),
                    ModalAction::AbortTx(id) => self.abort_tx(id),
                    ModalAction::RunAbortingTx {
                        tab,
                        kind,
                        confirmed,
                        params,
                        part,
                    } => {
                        if self.tabs.active().id == tab {
                            self.run_active(
                                exec::RunConsent::accepted(kind, confirmed, true, params, part),
                                kind,
                            );
                        }
                    }
                    ModalAction::RunDestructive(tab) => self.run_confirmed(tab, RunKind::Query),
                    ModalAction::RunAnalyze(tab) => {
                        self.run_confirmed(tab, RunKind::Explain { analyze: true })
                    }
                }
            }
            ModalOutcome::Submitted(action, text) => {
                self.modal = None;
                self.submit_prompt(action, text);
            }
            ModalOutcome::SaveConnection(c) => {
                if self.store_readonly {
                    // Keep the form (and what was typed) open instead of losing it.
                    self.set_status(tr(Msg::ConnectionsReadOnly), MessageLevel::Error);
                    return Control::Continue;
                }
                let form = match self.modal.take() {
                    Some(Modal::ConnectionForm(f)) => Some(*f),
                    _ => None,
                };
                // Saving an edit reconnects the tabs using the connection:
                // their transactions end first.
                let editing = self.store.get(&c.id).is_some();
                let in_tx = self.tabs.iter().any(|t| {
                    t.connection_id.as_deref() == Some(c.id.as_str()) && self.tab_in_tx(t.id)
                });
                if editing && in_tx && (self.tx_busy() || self.tx_form.is_some()) {
                    // Another edit already waits: keep this form open.
                    self.modal = form.map(|f| Modal::ConnectionForm(Box::new(f)));
                    self.refuse_while_busy();
                    return Control::Continue;
                }
                if editing && in_tx {
                    self.tx_form = form;
                    let origin = self.tabs.active().id;
                    return self.after_tx(origin, tx::AfterTx::EditConnection(Box::new(c)));
                }
                let typed = form
                    .as_ref()
                    .map(connect::FormSecrets::of)
                    .unwrap_or_default();
                self.save_edited_connection(c, typed);
            }
            ModalOutcome::TestConnection(c) => self.test_connection(c),
            ModalOutcome::Picked(i) => {
                self.modal = None;
                // The picker counts in display order (groups first).
                let order = crate::config::connections::display_order(&self.store.connections);
                if let Some(&index) = order.get(i) {
                    self.pick_connection(index);
                }
            }
            ModalOutcome::PickedDatabase(db) => self.pick_database(db),
            ModalOutcome::RunAction(a) => {
                self.modal = None;
                return self.dispatch(a);
            }
            ModalOutcome::CopyAs(st) => {
                self.modal = None;
                self.copy_format = st.format;
                self.copy_headers = st.headers;
                self.copy_selection();
            }
            ModalOutcome::Copy(text) => self.copy_text(text),
            ModalOutcome::Export(req) => {
                self.modal = None;
                self.request_export(req);
            }
            ModalOutcome::NewConnection => {
                // `run_after_pick` survives: saving the form runs the query.
                self.open_new_connection(None);
            }
        }
        Control::Continue
    }

    /// Saves the connection `c` of the form (new or edited) with the
    /// password typed there; reached from the picker opened by `F5`, uses
    /// it for the tab and runs.
    fn save_edited_connection(
        &mut self,
        c: crate::config::connections::ConnectionConfig,
        typed: connect::FormSecrets,
    ) {
        let id = c.id.clone();
        let run = self.run_after_pick.take();
        if self.save_connection(c, typed) && run.is_some() {
            if let Some(i) = self.store.connections.iter().position(|c| c.id == id) {
                self.run_after_pick = run;
                self.pick_connection(i);
            }
        }
    }

    /// Runs tab `tab` as `kind` with the statements its confirmation
    /// ([`Modal::ConfirmDestructive`], [`Modal::ConfirmAnalyze`]) accepted,
    /// unless another tab is active by now.
    fn run_confirmed(&mut self, tab: u64, kind: RunKind) {
        let confirmed = self.confirming_run.take();
        let params = self.confirming_params.take();
        let part = self.confirming_part.take();
        if self.tabs.active().id == tab {
            self.run_active(
                exec::RunConsent::accepted(kind, confirmed, false, params, part),
                kind,
            );
        }
    }

    /// `Ctrl+W`, `:q`: closes the active tab once its transaction ended
    /// and, when dirty, the user agreed.
    fn request_close_tab(&mut self) {
        let id = self.tabs.active().id;
        let _ = self.after_tx(id, tx::AfterTx::CloseTab);
    }

    /// Closes tab `id`, asking first when it has unsaved changes.
    fn close_tab_asking(&mut self, id: u64) {
        let Some(tab) = self.tabs.get(id) else {
            return;
        };
        if tab.buffer.is_dirty() {
            self.modal = Some(Modal::Confirm {
                title: tr(Msg::UnsavedTitle).to_string(),
                message: trf(Msg::DiscardChanges, &[("title", &tab.title)]),
                on_yes: ModalAction::CloseTab(tab.id),
            });
        } else {
            let id = tab.id;
            self.close_tab(id);
        }
    }

    fn close_tab(&mut self, id: u64) {
        self.close_sessions(|t| t.id == id);
        // The session is already closed, so there is nothing left to record.
        self.remove_draft(id);
        let _ = self.tabs.close(id);
        if self.tabs.is_empty() {
            self.tabs.open_console();
        }
        // Completion's worker of a key no other tab is on.
        self.release_completion_workers();
    }

    /// `Ctrl+Q`, `:q` on the last tab: quits once every transaction ended
    /// (one question per tab, in order) and the user agreed to lose
    /// unsaved files.
    fn request_quit(&mut self) -> Control {
        let origin = self.tabs.active().id;
        self.after_tx(origin, tx::AfterTx::Quit)
    }

    /// Asks before quitting with unsaved files. Consoles live in the saved
    /// session: with a dirty console the session is written right away, and
    /// consoles are listed only when saving it failed in this run.
    fn quit_asking(&mut self) -> Control {
        let dirty_console = self
            .tabs
            .iter()
            .any(|t| t.path.is_none() && t.buffer.is_dirty());
        if dirty_console && !self.persist_failed {
            if let Err(msg) = self.save_session_now() {
                self.persist_failed = true;
                self.set_status(
                    trf(Msg::SessionSaveFailed, &[("msg", &msg)]),
                    MessageLevel::Error,
                );
            }
        }
        let dirty: Vec<&str> = self
            .tabs
            .iter()
            .filter(|t| t.buffer.is_dirty() && (t.path.is_some() || self.persist_failed))
            .map(|t| t.title.as_str())
            .collect();
        if dirty.is_empty() {
            self.clean_quit = true;
            return Control::Quit;
        }
        let list = dirty.join(", ");
        self.modal = Some(Modal::Confirm {
            title: tr(Msg::KeyQuit).to_string(),
            message: trf(Msg::QuitDirty, &[("tabs", &list)]),
            on_yes: ModalAction::Quit,
        });
        Control::Continue
    }
}

/// Localized text of a workspace error (its `Display` is English-only).
fn ws_error_text(e: &WorkspaceError) -> String {
    match e {
        WorkspaceError::OutsideWorkspace => tr(Msg::WsOutside).to_string(),
        WorkspaceError::InvalidName => tr(Msg::WsInvalidName).to_string(),
        WorkspaceError::AlreadyExists => tr(Msg::WsExists).to_string(),
        WorkspaceError::NotUtf8 => tr(Msg::WsNotUtf8).to_string(),
        WorkspaceError::RenameNotUndone { left_at, source } => trf(
            Msg::WsRenameNotUndone,
            &[("msg", source), ("path", &left_at.display())],
        ),
        WorkspaceError::Io(io) => trf(Msg::WsIo, &[("msg", io)]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::MemorySecretStore;
    use crate::ssh::prompt::DenyPrompter;
    use crate::ssh::SshEnv;

    /// A session asks its questions, and lets destructive operations through,
    /// only where someone is there to answer: the editor tabs'.
    #[test]
    fn only_the_editor_tabs_are_attended() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (tx, _rx) = mpsc::channel();
        let app = App::new(
            AppPaths::under(tmp.path()).unwrap(),
            Settings::default(),
            Secrets::new(Arc::new(MemorySecretStore::new())),
            Tunnels::new(SshEnv::isolated(tmp.path())),
            Arc::new(DenyPrompter),
            rt.handle().clone(),
            tx,
        )
        .unwrap();
        assert!(app.connect_ctx().attended);
        let unattended = app.unattended_ctx();
        assert!(!unattended.attended && unattended.interactive);
        let quiet = app.quiet_ctx();
        assert!(!quiet.attended && !quiet.interactive);
    }
}
