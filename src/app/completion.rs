//! The autocompletion's metadata (design §6.2): each tab's search-path
//! schemas load in the background, one schema at a time, through the
//! metadata workers of the Databases tree (`dbpanel`).
//!
//! A load nobody asked for ([`Trigger::Implicit`]: a tab activated or
//! restored, its session connected) is quiet: its worker never asks for a
//! password or an SSH answer and never opens a tunnel, and what it cannot
//! reach stays [`LoadState::NeedsLogin`] until an explicit load
//! ([`Trigger::Explicit`]: a connection or database picked, `Ctrl+Space`
//! without metadata, the palette's reload) goes through the usual dialogs.
//! A failed request is noted in the Output once per schema and generation,
//! never in the status bar. A worker that cannot connect (or loses its
//! connection) is noted only for an explicit load, once per generation: a
//! quiet load leaves the reporting to the tab's own session, and loads
//! again when that session connects. A worker only completion uses closes
//! once no open tab is on its key (`dbpanel`).
//!
//! In the editor (design §6.6 and §6.7), with the standard keymap and in
//! vim's insert mode, keys reach the completion list and the snippet being
//! filled in before the action table and the keymap, in this order:
//!
//! 1. the open list's keys (`↓` `↑` `Ctrl+N` `Ctrl+P` `PageDown` `PageUp`,
//!    `Enter`/`Ctrl+Y` and `Tab` accept, `Esc`/`Ctrl+E` close);
//! 2. the snippet session's `Tab` and `Shift+Tab`;
//! 3. `Ctrl+Space` (`Ctrl+@`) opens the list, as `Ctrl+N`/`Ctrl+P` do in
//!    vim's insert mode;
//! 4. `Tab` right after a snippet's prefix expands it;
//! 5. the keymap.
//!
//! A name char or `.` typed (not pasted) asks for the list to open by itself
//! once no other key came for `[completion] auto_open_delay_ms`
//! ([`App::next_wakeup`], [`App::poll_timers`]); while it is open, typing
//! filters it at once. Vim's `.` repeats an accepted item, and a snippet
//! once filled in, as [`RecKey::Edit`](crate::editor::vim::RecKey::Edit)s
//! of the insert (the keys typed in a snippet are not recorded).

use std::collections::{BTreeSet, HashSet};
use std::ops::Range;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use super::dbpanel::Asker;
use super::layout::Focus;
use super::App;
use crate::config::settings::Keymap;
use crate::db::types::{DriverKind, StatementKind, TxMode};
use crate::db::worker::{MetadataRequest, MetadataResponse, TxOp};
use crate::db::DbError;
use crate::editor::completion::CompletionState;
use crate::editor::vim::Mode;
use crate::editor::{SessionStep, SnippetSession};
use crate::i18n::{tr, trf, Msg};
use crate::metadata::{default_database, has_database_level, Catalog, LoadState, MetaKey};
use crate::snippets::SnippetStore;
use crate::sql::complete::{
    analyze, complete, replace_range, Clause, Completion, Context, ContextKind, Insertion,
    MetaStatus, Request, Source,
};
use crate::sql::{classify, statement_at, tokenize, Dialect, TokenKind};
use crate::ssh::SshError;
use crate::ui::statusbar::MessageLevel;

/// What started a completion metadata load.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// The user asked (a connection or database picked, `Ctrl+Space`
    /// without metadata, the palette's reload): the usual dialogs may
    /// come up, and what failed or needed a login is loaded again.
    Explicit,
    /// Nobody asked (a tab activated or restored): never asks anything,
    /// never opens an SSH tunnel, and never retries what already failed.
    Implicit,
}

/// Whether a quiet load stopped for want of something only the user can
/// give: a password, or an SSH tunnel that is not open.
pub fn needs_login(e: &DbError) -> bool {
    super::connect::needs_password(e)
        || matches!(e, DbError::Ssh(s) if matches!(**s, SshError::NotEstablished))
}

/// Which loads that did not complete are started again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Retry {
    /// None of them.
    None,
    /// Those that needed a login (a password or tunnel may be there now)
    /// and those that stopped because the worker could not connect or
    /// lost its connection (the server may be back).
    Login,
    /// Those that needed a login and those that failed.
    All,
}

impl Retry {
    /// Whether a load in `state` starts again; `conn_failed`: it stopped
    /// for want of a connection, not because its request failed.
    fn allows(self, state: &LoadState, conn_failed: bool) -> bool {
        match self {
            Retry::None => false,
            Retry::Login => match state {
                LoadState::NeedsLogin => true,
                LoadState::Failed(_) => conn_failed,
                _ => false,
            },
            Retry::All => matches!(state, LoadState::NeedsLogin | LoadState::Failed(_)),
        }
    }
}

/// What completion loads for one [`MetaKey`].
#[derive(Debug, Default)]
pub(super) struct KeyLoad {
    /// How far the search path has loaded (always loaded on MySQL and
    /// MariaDB, where it is the tab's database); `None` until asked.
    path: Option<LoadState>,
    /// The schemas completion asked for.
    schemas: BTreeSet<String>,
    /// Whether the last explicit load came from completion itself
    /// (`Ctrl+Space`, the palette's reload), so that a missing password
    /// opens the dialog, once: it is reset when that dialog opened, the
    /// worker connected or failed, or nothing was left to load. A load after the picker leaves the
    /// dialog to the picker's list and to the run, and loads once one of
    /// them connects.
    ask_password: bool,
    /// Whether a direct metadata request (`Ctrl+Space`, the palette's
    /// reload) waits for its worker: if it cannot connect, that is noted
    /// in the Output. Never set by the picker's load. Reset when the worker
    /// connected or failed, or nothing was left to load.
    explicit: bool,
    /// The schemas that stopped loading because the worker could not
    /// connect or lost its connection (not because their request failed):
    /// the tab's next `Connected` loads them again.
    conn_failed: HashSet<String>,
    /// Likewise for the search path.
    path_conn_failed: bool,
    /// Whether the list of schemas is asked again by the next load: its
    /// worker closed before answering.
    list_again: bool,
    /// The generation `noted` and `conn_noted` belong to.
    noted_generation: u64,
    /// The schemas whose failure was noted in this generation.
    noted: HashSet<String>,
    /// Whether a connection failure was noted in this generation.
    conn_noted: bool,
}

impl KeyLoad {
    /// Forgets the notes of an older generation than `generation`.
    fn notes_at(&mut self, generation: u64) {
        if self.noted_generation != generation {
            self.noted_generation = generation;
            self.noted.clear();
            self.conn_noted = false;
        }
    }
}

impl App {
    /// Loads the completion metadata of tab `tab_id`'s connection: its
    /// search path, the list of schemas and every search-path schema not
    /// loaded or loading. An explicit load may ask the user and loads again
    /// what needed a login or failed; an implicit one never asks anything
    /// (see [`Trigger`]). Nothing happens for a tab without a connection.
    pub fn ensure_completion_metadata(&mut self, tab_id: u64, trigger: Trigger) {
        match trigger {
            Trigger::Explicit => {
                self.allow_password_dialog(tab_id);
                self.mark_explicit(tab_id);
                self.load_tab(tab_id, true, Retry::All);
            }
            Trigger::Implicit => self.load_tab(tab_id, false, Retry::None),
        }
    }

    /// The load after the picker chose a connection or database for tab
    /// `tab_id`: interactive, but a missing password only leaves the
    /// schemas as [`LoadState::NeedsLogin`] (see [`KeyLoad::ask_password`])
    /// and a connection failure is not noted (see [`KeyLoad::explicit`]):
    /// the tab's own session reports it.
    pub(super) fn completion_after_pick(&mut self, tab_id: u64) {
        if let Some((key, _)) = self.completion_catalog(tab_id) {
            self.completion_loads.entry(key).or_default().ask_password = false;
        }
        self.load_tab(tab_id, true, Retry::All);
    }

    /// Marks the load of tab `tab_id`'s key as a direct request (see
    /// [`KeyLoad::explicit`]).
    fn mark_explicit(&mut self, tab_id: u64) {
        if let Some((key, _)) = self.completion_catalog(tab_id) {
            self.completion_loads.entry(key).or_default().explicit = true;
        }
    }

    /// Lets the next missing password of tab `tab_id`'s key open the
    /// password dialog.
    fn allow_password_dialog(&mut self, tab_id: u64) {
        if let Some((key, _)) = self.completion_catalog(tab_id) {
            self.completion_loads.entry(key).or_default().ask_password = true;
        }
    }

    /// Whether a missing password for `key` may open the dialog for
    /// completion: only for an explicit load from completion itself, until
    /// that dialog opened or the load connected or failed.
    pub fn completion_asks_password(&self, key: &MetaKey) -> bool {
        self.completion_loads
            .get(key)
            .is_some_and(|l| l.ask_password)
    }

    /// Loads `schema` of `key` for completion, when it has not loaded and
    /// is not loading (an explicit load also when it needed a login or
    /// failed, in a new generation).
    pub fn ensure_schema(&mut self, key: &MetaKey, schema: &str, trigger: Trigger) {
        let (interactive, retry) = match trigger {
            Trigger::Explicit => (true, Retry::All),
            Trigger::Implicit => (false, Retry::None),
        };
        let load = self.completion_loads.entry(key.clone()).or_default();
        if trigger == Trigger::Explicit {
            load.ask_password = true;
            load.explicit = true;
        }
        match self.cache.schema_state(key, schema).cloned() {
            None => self.ask_schema(key, schema, interactive),
            Some(state) if retry.allows(&state, false) => {
                self.restart(key, interactive, retry);
                if self.cache.schema_state(key, schema) != Some(&LoadState::Pending) {
                    self.ask_schema(key, schema, interactive);
                }
            }
            Some(_) => {}
        }
    }

    /// The metadata key completion uses for tab `tab_id`, and its search
    /// path when the tab gives it: on MySQL and MariaDB, the tab's
    /// database (the session's, else the one picked); elsewhere `None`
    /// (the server's search path is loaded). `None` without a connection.
    pub fn completion_catalog(&self, tab_id: u64) -> Option<(MetaKey, Option<Vec<String>>)> {
        let tab = self.tabs.get(tab_id)?;
        let cfg = self.store.get(tab.connection_id.as_deref()?)?;
        if matches!(cfg.kind, DriverKind::Mysql | DriverKind::Mariadb) {
            let database = tab
                .use_pending
                .clone()
                .or_else(|| tab.session_database.clone())
                .or_else(|| tab.database.clone());
            let key = MetaKey::new(&cfg.id, None);
            return Some((key, Some(database.into_iter().collect())));
        }
        let database = if has_database_level(cfg) {
            tab.database.clone().or_else(|| default_database(cfg))
        } else {
            None
        };
        Some((MetaKey::new(&cfg.id, database.as_deref()), None))
    }

    /// How far completion loaded the search path of `key`; `None` until
    /// a load asked for it. [`LoadState::NeedsLogin`] when a quiet load
    /// could not connect without the user.
    pub fn completion_search_path_state(&self, key: &MetaKey) -> Option<&LoadState> {
        self.completion_loads.get(key)?.path.as_ref()
    }

    /// Loads the completion metadata of tab `tab_id` (see
    /// [`App::load_key`]).
    pub(super) fn load_tab(&mut self, tab_id: u64, interactive: bool, retry: Retry) {
        if let Some((key, path)) = self.completion_catalog(tab_id) {
            self.load_key(&key, path, interactive, retry);
        }
    }

    /// Loads the completion metadata of `key`: what `retry` allows is
    /// started again (in a new generation), then the search path (unless
    /// the tab gives it as `tab_path`), the list of schemas and the
    /// search-path schemas never asked for. An `interactive` load never
    /// waits for a quiet worker still connecting (it takes its place).
    pub(super) fn load_key(
        &mut self,
        key: &MetaKey,
        tab_path: Option<Vec<String>>,
        interactive: bool,
        retry: Retry,
    ) {
        let Some(cfg) = self.store.get(&key.conn) else {
            return;
        };
        let from_tab = matches!(cfg.kind, DriverKind::Mysql | DriverKind::Mariadb);
        let load = self.completion_loads.entry(key.clone()).or_default();
        let fresh = load.path.is_none() && load.schemas.is_empty();
        // A new generation takes an interactive worker itself, sending
        // it what was not answered once (at the new generation).
        let restarted = self.restart(key, interactive, retry);
        if interactive
            && self
                .meta
                .get(key)
                .is_some_and(|w| !w.interactive && !w.connected)
        {
            self.meta_worker(key, true);
        }
        if from_tab {
            if tab_path.is_some() {
                self.set_path_state(key, LoadState::Loaded);
            }
        } else if self
            .completion_loads
            .get(key)
            .is_some_and(|l| l.path.is_none())
        {
            self.set_path_state(key, LoadState::Pending);
            self.send_meta(
                key,
                MetadataRequest::SearchPath,
                Asker::Completion,
                interactive,
            );
        }
        let list_again = self
            .completion_loads
            .get_mut(key)
            .is_some_and(|l| std::mem::take(&mut l.list_again));
        if (fresh || restarted || list_again) && self.cache.schemas(key).is_none() {
            self.send_meta(
                key,
                MetadataRequest::Schemas,
                Asker::Completion,
                interactive,
            );
        }
        let path = match tab_path {
            Some(p) if from_tab => p,
            _ => self
                .cache
                .search_path(key)
                .map(<[String]>::to_vec)
                .unwrap_or_default(),
        };
        let path_loaded =
            from_tab || self.completion_search_path_state(key) == Some(&LoadState::Loaded);
        if path_loaded {
            self.ask_new_schemas(key, &path, interactive);
        }
        // Nothing to load (all there): the explicit load is complete.
        let waiting = self
            .meta_unanswered
            .get(key)
            .is_some_and(|asked| asked.iter().any(|a| a.by == Asker::Completion));
        if !waiting {
            if let Some(load) = self.completion_loads.get_mut(key) {
                load.ask_password = false;
                load.explicit = false;
            }
        }
    }

    /// Starts again, in a new generation, the loads of `key` that `retry`
    /// allows (and, with them, everything still loading or loaded).
    /// Returns whether it did.
    fn restart(&mut self, key: &MetaKey, interactive: bool, retry: Retry) -> bool {
        let Some(load) = self.completion_loads.get(key) else {
            return false;
        };
        let path = load
            .path
            .as_ref()
            .is_some_and(|s| retry.allows(s, load.path_conn_failed));
        let retried: Vec<String> = load
            .schemas
            .iter()
            .filter(|s| {
                self.cache
                    .schema_state(key, s)
                    .is_some_and(|st| retry.allows(st, load.conn_failed.contains(*s)))
            })
            .cloned()
            .collect();
        if !path && retried.is_empty() {
            return false;
        }
        if let Some(load) = self.completion_loads.get_mut(key) {
            if path {
                load.path = None;
                load.path_conn_failed = false;
            }
            for s in &retried {
                load.conn_failed.remove(s);
            }
        }
        for s in &retried {
            self.cache.set_schema_state(key, s, LoadState::Pending);
        }
        self.new_generation(key, interactive);
        true
    }

    /// Starts a new generation of `key` (see [`MetadataCache::refresh`]):
    /// what its worker has not answered yet is asked again at the new
    /// generation (older answers are dropped), and every schema
    /// completion tracks that is now loading is asked for again.
    ///
    /// [`MetadataCache::refresh`]: crate::metadata::MetadataCache::refresh
    fn new_generation(&mut self, key: &MetaKey, interactive: bool) {
        let generation = self.cache.refresh(key);
        let mut stale = Vec::new();
        for a in self.meta_unanswered.entry(key.clone()).or_default() {
            if a.generation < generation {
                a.generation = generation;
                stale.push(a.request.clone());
            }
        }
        // A worker that takes the place of a quiet one is sent every
        // request not answered, already at the new generation.
        let before = self.metadata_session(key);
        if let Some(h) = self.meta_worker(key, interactive) {
            if before == Some(h.id) {
                for request in stale {
                    h.send(crate::db::worker::SessionCommand::LoadMetadata {
                        generation,
                        request,
                    });
                }
            }
        }
        let pending: Vec<String> = self
            .completion_loads
            .get(key)
            .map(|l| {
                l.schemas
                    .iter()
                    .filter(|s| self.cache.schema_state(key, s) == Some(&LoadState::Pending))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        for s in pending {
            self.ask_schema(key, &s, interactive);
        }
    }

    /// Asks for the schemas of `path` that never loaded nor were asked for.
    fn ask_new_schemas(&mut self, key: &MetaKey, path: &[String], interactive: bool) {
        for schema in path {
            if self.cache.schema_state(key, schema).is_none() {
                self.ask_schema(key, schema, interactive);
            }
        }
    }

    /// Marks `schema` of `key` as loading and asks for its tables, columns
    /// and foreign keys.
    fn ask_schema(&mut self, key: &MetaKey, schema: &str, interactive: bool) {
        self.cache.set_schema_state(key, schema, LoadState::Pending);
        if let Some(load) = self.completion_loads.get_mut(key) {
            load.schemas.insert(schema.to_string());
        }
        let schema = schema.to_string();
        for request in [
            MetadataRequest::Tables {
                schema: schema.clone(),
            },
            MetadataRequest::Columns {
                schema: schema.clone(),
            },
            MetadataRequest::ForeignKeys { schema },
        ] {
            self.send_meta(key, request, Asker::Completion, interactive);
        }
    }

    fn set_path_state(&mut self, key: &MetaKey, state: LoadState) {
        if let Some(load) = self.completion_loads.get_mut(key) {
            load.path = Some(state);
        }
    }

    /// A metadata answer of the current generation for `key`: the search
    /// path brings its schemas, a failure is noted.
    pub(super) fn completion_answer(
        &mut self,
        key: &MetaKey,
        request: &MetadataRequest,
        result: &Result<MetadataResponse, DbError>,
    ) {
        let Some(load) = self.completion_loads.get(key) else {
            return;
        };
        let from_tab = self
            .store
            .get(&key.conn)
            .is_some_and(|c| matches!(c.kind, DriverKind::Mysql | DriverKind::Mariadb));
        let path_pending = load.path == Some(LoadState::Pending);
        match (request, result) {
            (MetadataRequest::SearchPath, Ok(MetadataResponse::SearchPath(path))) if !from_tab => {
                self.set_path_state(key, LoadState::Loaded);
                let interactive = self.meta.get(key).is_some_and(|w| w.interactive);
                let path = path.clone();
                self.ask_new_schemas(key, &path, interactive);
            }
            (MetadataRequest::SearchPath, Err(e)) if path_pending => {
                let msg = e.localized();
                self.set_path_state(key, LoadState::Failed(msg.clone()));
                let label = self.key_label(key);
                self.note(key, &label, &msg);
            }
            (
                MetadataRequest::Tables { schema }
                | MetadataRequest::Columns { schema }
                | MetadataRequest::ForeignKeys { schema },
                Err(e),
            ) if load.schemas.contains(schema)
                && self.cache.schema_state(key, schema) == Some(&LoadState::Pending) =>
            {
                let msg = e.localized();
                self.cache
                    .set_schema_state(key, schema, LoadState::Failed(msg.clone()));
                let schema = schema.clone();
                self.note(key, &schema, &msg);
            }
            _ => {}
        }
    }

    /// The metadata worker of `key` stopped before answering (it could
    /// not connect, or lost its connection): what completion still waited
    /// for becomes `state`. Not noted in the Output: a run on the
    /// connection reports why it cannot connect.
    pub(super) fn completion_worker_failed(&mut self, key: &MetaKey, state: &LoadState) {
        let Some(load) = self.completion_loads.get_mut(key) else {
            return;
        };
        load.ask_password = false;
        let explicit = std::mem::take(&mut load.explicit);
        let path = load.path == Some(LoadState::Pending);
        if path {
            load.path = Some(state.clone());
            load.path_conn_failed = true;
        }
        let waiting: Vec<String> = load
            .schemas
            .iter()
            .filter(|s| self.cache.schema_state(key, s) == Some(&LoadState::Pending))
            .cloned()
            .collect();
        load.conn_failed.extend(waiting.iter().cloned());
        for s in &waiting {
            self.cache.set_schema_state(key, s, state.clone());
        }
        // An explicit load reports why it stopped.
        if let (true, true, LoadState::Failed(msg)) = (explicit, path || !waiting.is_empty(), state)
        {
            self.note_connection(key, msg);
        }
    }

    /// What completion waited for from the worker of `key`, closed
    /// because only completion used it and no open tab is on `key` any
    /// more, is forgotten: the next load of `key` asks for it again.
    /// Whatever loaded stays cached.
    pub(super) fn completion_worker_released(&mut self, key: &MetaKey) {
        let listed = self.cache.schemas(key).is_some();
        let Some(load) = self.completion_loads.get_mut(key) else {
            return;
        };
        if load.path == Some(LoadState::Pending) {
            load.path = None;
        }
        if !listed {
            load.list_again = true;
        }
        let waiting: Vec<String> = load
            .schemas
            .iter()
            .filter(|s| self.cache.schema_state(key, s) == Some(&LoadState::Pending))
            .cloned()
            .collect();
        for s in &waiting {
            self.cache.forget_state(key, s);
        }
    }

    /// The metadata worker of `key` connected: what needed a login loads
    /// now (a password or tunnel came meanwhile).
    pub(super) fn completion_worker_connected(&mut self, key: &MetaKey) {
        if let Some(load) = self.completion_loads.get_mut(key) {
            load.ask_password = false;
            load.explicit = false;
            self.completion_reload_after_login(key);
        }
    }

    /// Loads again, quietly, what needed a login for `key`, with the
    /// active tab's path when it is the active tab's key.
    fn completion_reload_after_login(&mut self, key: &MetaKey) {
        let active = self.tabs.active().id;
        let path = match self.completion_catalog(active) {
            Some((k, path)) if k == *key => path,
            _ => None,
        };
        self.load_key(key, path, false, Retry::Login);
    }

    /// The password dialog brought a password for an explicit load of
    /// `key`: it loads again, now able to ask.
    pub(super) fn completion_resume(&mut self, key: &MetaKey) {
        let active = self.tabs.active().id;
        let path = match self.completion_catalog(active) {
            Some((k, path)) if k == *key => path,
            _ => None,
        };
        let load = self.completion_loads.entry(key.clone()).or_default();
        load.ask_password = true;
        load.explicit = true;
        self.load_key(key, path, true, Retry::All);
    }

    /// The session of tab `tab_id` connected: its metadata loads quietly,
    /// including what needed a login (its password or tunnel is there
    /// now) and what stopped for want of a connection (the server is
    /// reachable now). Once per `Connected`: a quiet worker that fails
    /// again waits for the next one.
    pub(super) fn completion_tab_connected(&mut self, tab_id: u64) {
        self.load_tab(tab_id, false, Retry::Login);
    }

    /// The session of tab `tab_id` moved to another database (MySQL
    /// `USE`): that database loads quietly.
    pub(super) fn completion_tab_moved(&mut self, tab_id: u64) {
        self.load_tab(tab_id, false, Retry::None);
    }

    /// A DDL statement of tab `tab_id` succeeded: the metadata refreshes
    /// now, or in manual mode once the transaction commits. MySQL and
    /// MariaDB commit DDL implicitly: there it refreshes now in any mode.
    pub(super) fn after_ddl(&mut self, tab_id: u64) {
        let implicit_commit = self.tab_dialect(tab_id) == Some(Dialect::Mysql);
        let Some(tab) = self.tabs.get_mut(tab_id) else {
            return;
        };
        if tab.tx_mode == TxMode::Manual && !implicit_commit {
            tab.ddl_pending = true;
            return;
        }
        self.refresh_completion(tab_id);
    }

    /// The SQL dialect of tab `tab_id`'s connection.
    fn tab_dialect(&self, tab_id: u64) -> Option<Dialect> {
        let conn = self.tabs.get(tab_id)?.connection_id.as_deref()?;
        Some(Dialect::for_kind(self.store.get(conn)?.kind))
    }

    /// Whether statement `index` of run `run_id` of tab `tab_id` ends the
    /// transaction, typed as SQL: `COMMIT` (or PostgreSQL's `END`) as a
    /// Commit, `ROLLBACK` (not `ROLLBACK TO` a savepoint) as a Rollback.
    pub(super) fn typed_tx_end(&self, tab_id: u64, run_id: u64, index: usize) -> Option<TxOp> {
        let dialect = self.tab_dialect(tab_id)?;
        let tab = self.tabs.get(tab_id)?;
        let run = tab
            .pending
            .iter()
            .chain(tab.stale.iter())
            .find(|r| r.run_id == run_id)?;
        let sql = &run.statements.get(index)?.sql;
        if classify(sql, dialect) != StatementKind::Transaction {
            return None;
        }
        let words: Vec<String> = tokenize(sql, dialect)
            .into_iter()
            .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment))
            .take(4)
            .map(|t| sql[t.start..t.end].to_ascii_uppercase())
            .collect();
        match words.first().map(String::as_str) {
            Some("COMMIT" | "END") => Some(TxOp::Commit),
            Some("ROLLBACK") if !words.iter().any(|w| w == "TO") => Some(TxOp::Rollback),
            _ => None,
        }
    }

    /// A Commit or Rollback of tab `tab_id` answered (from the transaction
    /// commands, or typed as SQL): a committed DDL refreshes the metadata;
    /// a rollback forgets it (MySQL and MariaDB never wait: see
    /// [`App::after_ddl`]).
    pub(super) fn completion_tx_done(&mut self, tab_id: u64, op: TxOp, ok: bool) {
        let Some(tab) = self.tabs.get_mut(tab_id) else {
            return;
        };
        match op {
            TxOp::Commit if ok && tab.ddl_pending => {
                tab.ddl_pending = false;
                self.refresh_completion(tab_id);
            }
            TxOp::Rollback => tab.ddl_pending = false,
            _ => {}
        }
    }

    /// Refreshes, on the worker already there, the metadata completion
    /// loaded for tab `tab_id`: the cached data answers until the new
    /// answers replace it.
    fn refresh_completion(&mut self, tab_id: u64) {
        let Some((key, _)) = self.completion_catalog(tab_id) else {
            return;
        };
        if !self.completion_loads.contains_key(&key) {
            return;
        }
        let interactive = self.meta.get(&key).is_some_and(|w| w.interactive);
        self.new_generation(&key, interactive);
        let from_tab = self
            .store
            .get(&key.conn)
            .is_some_and(|c| matches!(c.kind, DriverKind::Mysql | DriverKind::Mariadb));
        if !from_tab {
            self.send_meta(
                &key,
                MetadataRequest::SearchPath,
                Asker::Completion,
                interactive,
            );
        }
        self.send_meta(
            &key,
            MetadataRequest::Schemas,
            Asker::Completion,
            interactive,
        );
    }

    /// Notes the failure of `schema` of `key` in the Output, once per
    /// schema and generation.
    fn note(&mut self, key: &MetaKey, schema: &str, msg: &str) {
        let generation = self.cache.generation(key);
        let Some(load) = self.completion_loads.get_mut(key) else {
            return;
        };
        load.notes_at(generation);
        if !load.noted.insert(schema.to_string()) {
            return;
        }
        let text = trf(
            Msg::CompletionMetaNotice,
            &[("schema", &schema), ("msg", &msg)],
        );
        self.record_notice(&key.conn, text);
    }

    /// Notes in the Output that an explicit load of `key` could not reach
    /// its connection, once per generation.
    fn note_connection(&mut self, key: &MetaKey, msg: &str) {
        let generation = self.cache.generation(key);
        let name = self
            .store
            .get(&key.conn)
            .map_or_else(|| key.conn.clone(), |c| c.name.clone());
        let Some(load) = self.completion_loads.get_mut(key) else {
            return;
        };
        load.notes_at(generation);
        if std::mem::replace(&mut load.conn_noted, true) {
            return;
        }
        let text = trf(Msg::CompletionConnNotice, &[("conn", &name), ("msg", &msg)]);
        self.record_notice(&key.conn, text);
    }

    /// How a failure of `key` as a whole is named: its database, else its
    /// connection.
    fn key_label(&self, key: &MetaKey) -> String {
        key.database.clone().unwrap_or_else(|| {
            self.store
                .get(&key.conn)
                .map_or_else(|| key.conn.clone(), |c| c.name.clone())
        })
    }

    /// "Reload metadata" outside the Databases panel (the palette, from
    /// the editor): the active tab's key closes its worker, drops its
    /// cache once and loads again explicitly, with every schema completion
    /// had asked for. The tree is left as it is: nothing expands or
    /// collapses, and only its expanded nodes on that key are asked for
    /// again.
    pub(super) fn reload_editor_metadata(&mut self) {
        let active = self.tabs.active().id;
        let Some((key, _)) = self.completion_catalog(active) else {
            self.set_status(tr(Msg::TabWithoutConnection), MessageLevel::Warning);
            return;
        };
        let asked = self.completion_schemas(&key);
        self.close_meta_workers(|k| *k == key);
        self.cache.clear(&key);
        self.completion_loads.remove(&key);
        for request in self.tree.reask(&key, &self.cache) {
            self.request_metadata(&key, request);
        }
        self.completion_reloaded(active, &key, asked);
    }

    /// The schemas completion asked for on `key`.
    pub(super) fn completion_schemas(&self, key: &MetaKey) -> Vec<String> {
        self.completion_loads
            .get(key)
            .map(|l| l.schemas.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// The metadata of `key`, tab `tab_id`'s, was dropped by a reload: it
    /// loads again explicitly, with the schemas completion had `asked`
    /// for (in the generation the reload started: no other refresh).
    pub(super) fn completion_reloaded(&mut self, tab_id: u64, key: &MetaKey, asked: Vec<String>) {
        self.ensure_completion_metadata(tab_id, Trigger::Explicit);
        for schema in asked {
            if self.cache.schema_state(key, &schema).is_none() {
                self.ask_schema(key, &schema, true);
            }
        }
    }

    /// The palette's "Reload snippets": reads `snippets.toml` again; an
    /// invalid file leaves only the built-ins, with a warning.
    pub(super) fn reload_snippets(&mut self) {
        let (store, warning) = SnippetStore::load(&self.snippets_path);
        self.snippets = store;
        match warning {
            Some(w) => {
                self.record_notice("", w.clone());
                self.set_status(w, MessageLevel::Warning);
            }
            None => self.set_status(tr(Msg::SnippetsReloaded), MessageLevel::Info),
        }
    }
}

/// How long `Ctrl+Space` shows "no suggestions" when nothing fits.
const EMPTY_FOR: Duration = Duration::from_millis(1500);

/// The editor before a key, to tell afterwards what the key did.
#[derive(Debug, Clone, Copy)]
pub(super) struct KeyWatch {
    /// The active tab.
    tab: u64,
    /// Its buffer's version.
    version: u64,
}

/// The analyzed cursor of a tab: the context, and where accepting an item
/// writes, in chars of the buffer.
struct Analyzed {
    context: Context,
    dialect: Dialect,
    /// What `Enter` replaces.
    enter: Range<usize>,
    /// What `Tab` replaces (through the rest of the name).
    tab: Range<usize>,
    /// The cursor.
    cursor: usize,
}

/// A completion list computed for the cursor of a tab.
struct Computed {
    analyzed: Analyzed,
    completion: Completion,
    /// The metadata key of the tab's connection.
    key: Option<MetaKey>,
    /// The schemas the context names whose metadata did not load.
    schemas: Vec<String>,
}

/// Whether typing `c` asks for the list (a char of a name, or `.`).
fn is_trigger(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '.'
}

/// How much a status says something is missing (as the core ranks them).
fn severity(s: MetaStatus) -> u8 {
    match s {
        MetaStatus::Ready => 0,
        MetaStatus::Loading => 1,
        MetaStatus::Failed => 2,
        MetaStatus::NeedsLogin => 3,
    }
}

/// The byte range of the statement the cursor at byte `cursor` of `text`
/// is in. A cursor after the end of a statement, separated from it only
/// by spaces and comments (no `;`, no blank line), continues it; anywhere
/// else between statements it starts a new, empty one.
fn statement_range(text: &str, cursor: usize, dialect: Dialect) -> Range<usize> {
    match statement_at(text, cursor, dialect) {
        Some(r) if r.start <= cursor && cursor <= r.end => r,
        Some(r) if r.end < cursor && continues(&text[r.end..cursor], dialect) => r.start..cursor,
        _ => cursor..cursor,
    }
}

/// Whether `gap`, between a statement and the cursor, keeps the cursor in
/// that statement: no `;` and no blank line.
fn continues(gap: &str, dialect: Dialect) -> bool {
    tokenize(gap, dialect).iter().all(|t| match t.kind {
        TokenKind::Semicolon => false,
        TokenKind::Whitespace => gap[t.start..t.end].matches('\n').count() < 2,
        _ => true,
    })
}

/// The status the search path of the tab's key adds, for a context that
/// needs names: the path is what the schemas come from.
fn path_status(state: Option<&LoadState>) -> MetaStatus {
    match state {
        Some(LoadState::Pending) => MetaStatus::Loading,
        Some(LoadState::NeedsLogin) => MetaStatus::NeedsLogin,
        Some(LoadState::Failed(_)) => MetaStatus::Failed,
        Some(LoadState::Loaded) | None => MetaStatus::Ready,
    }
}

/// The schemas `ctx` names (as qualifier, or of the tables in scope) that
/// `cat` lists and that did not load.
fn named_schemas(ctx: &Context, cat: &Catalog) -> Vec<String> {
    let mut names: Vec<&str> = Vec::new();
    match &ctx.kind {
        ContextKind::TableName {
            schema: Some(s), ..
        } => names.push(s),
        ContextKind::ColumnOf { qualifier } if qualifier.len() >= 2 => {
            names.push(&qualifier[qualifier.len() - 2]);
        }
        ContextKind::ColumnOf { qualifier } => names.extend(qualifier.first().map(String::as_str)),
        _ => {}
    }
    names.extend(ctx.scope.tables.iter().filter_map(|t| match &t.source {
        Source::Table(r) => r.schema.as_deref(),
        Source::Cte(_) | Source::Subquery(_) => None,
    }));
    let mut out: Vec<String> = Vec::new();
    for n in names {
        let listed = cat.schemas().iter().any(|s| s.name == n);
        if listed && cat.state(n) != LoadState::Loaded && !out.iter().any(|o| o == n) {
            out.push(n.to_string());
        }
    }
    out
}

impl App {
    /// Whether the editor takes the completion keys now: it has the focus
    /// with no modal and no find bar, with the standard keymap or in vim's
    /// insert mode (command line closed).
    fn completion_keys_active(&self) -> bool {
        let tab = self.tabs.active();
        self.focus == Focus::Editor
            && self.modal.is_none()
            && tab.find.is_none()
            && match self.keymap {
                Keymap::Standard => true,
                Keymap::Vim => tab.vim.mode() == Mode::Insert && tab.vim.cmdline().is_none(),
            }
    }

    /// The editor before a key that may type, for
    /// [`App::completion_after_key`]; `None` when the editor does not take
    /// the completion keys.
    pub(super) fn completion_watch(&self) -> Option<KeyWatch> {
        self.completion_keys_active().then(|| {
            let tab = self.tabs.active();
            KeyWatch {
                tab: tab.id,
                version: tab.buffer.version(),
            }
        })
    }

    /// Gives `k` to the completion list, the snippet session and the
    /// completion shortcuts, in the order of the module docs; `true` when
    /// one of them used it. A key they leave may still close the list (a
    /// move, any key that does not type a name) or end the snippet (`Esc`)
    /// before it goes on.
    pub(super) fn completion_key(&mut self, k: &KeyEvent) -> bool {
        if k.kind == KeyEventKind::Release || !self.completion_keys_active() {
            return false;
        }
        let vim = self.keymap == Keymap::Vim;
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let plain = !ctrl && !alt;
        let chord = |c: char| {
            ctrl && !alt && matches!(k.code, KeyCode::Char(x) if x.eq_ignore_ascii_case(&c))
        };
        // Vim's insert mode leaves on `Ctrl+C` too.
        let escape = (k.code == KeyCode::Esc && plain) || (vim && chord('c'));
        let open_keys = chord(' ') || chord('@');
        let tab_id = self.tabs.active().id;
        if self.tabs.active().completion.is_some() {
            let walk = |app: &mut App, f: &dyn Fn(&mut CompletionState)| {
                if let Some(l) = app.tabs.active_mut().completion.as_mut() {
                    f(l);
                }
                true
            };
            return match k.code {
                KeyCode::Down if plain => walk(self, &|l| l.move_by(1)),
                KeyCode::Up if plain => walk(self, &|l| l.move_by(-1)),
                KeyCode::PageDown if plain => walk(self, &|l| l.page(1)),
                KeyCode::PageUp if plain => walk(self, &|l| l.page(-1)),
                _ if chord('n') => walk(self, &|l| l.move_by(1)),
                _ if chord('p') => walk(self, &|l| l.move_by(-1)),
                KeyCode::Enter if plain => self.accept_item(false),
                _ if chord('y') => self.accept_item(false),
                KeyCode::Tab if plain => self.accept_item(true),
                _ if escape || chord('e') => {
                    self.close_list(tab_id);
                    true
                }
                _ if open_keys => {
                    self.open_list(true);
                    true
                }
                // Typing a name filters the list once typed.
                KeyCode::Char(c) if ctrl == alt && is_trigger(c) => false,
                KeyCode::Backspace if plain => false,
                // Anything else closes it, then does what it does.
                _ => {
                    self.close_list(tab_id);
                    false
                }
            };
        }
        if self.tabs.active().snippet.is_some() {
            match k.code {
                KeyCode::Tab if plain => {
                    let tab = self.tabs.active_mut();
                    let step = match tab.snippet.as_mut() {
                        Some(s) => s.next(&mut tab.buffer),
                        None => SessionStep::Finished,
                    };
                    if step == SessionStep::Finished {
                        self.end_snippet(tab_id);
                    }
                    return true;
                }
                KeyCode::BackTab if !ctrl && !alt => {
                    let tab = self.tabs.active_mut();
                    let step = match tab.snippet.as_mut() {
                        Some(s) => s.prev(&mut tab.buffer),
                        None => SessionStep::Finished,
                    };
                    if step == SessionStep::Finished {
                        self.end_snippet(tab_id);
                    }
                    return true;
                }
                // Ended before `Esc` reaches vim, so that `.` records the
                // snippet before the `Esc`.
                _ if escape => self.end_snippet(tab_id),
                _ => {}
            }
        }
        if open_keys || (vim && (chord('n') || chord('p'))) {
            self.open_list(true);
            return true;
        }
        if k.code == KeyCode::Tab && plain {
            return self.expand_typed_snippet(tab_id);
        }
        false
    }

    /// After a key the completion layer left to the editor: a name char or
    /// `.` typed filters the open list, or asks for it to open after the
    /// delay; `Backspace` filters the open list. Any other key closes the
    /// list and cancels the auto-open it waited for (a paste, an undo, a
    /// move).
    pub(super) fn completion_after_key(&mut self, k: &KeyEvent, w: KeyWatch) {
        let tab = self.tabs.active();
        if tab.id != w.tab || !self.completion_keys_active() {
            return;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        let changed = tab.buffer.version() != w.version;
        // AltGr arrives as Ctrl+Alt and types.
        let typed = changed && matches!(k.code, KeyCode::Char(c) if ctrl == alt && is_trigger(c));
        let erased = changed && k.code == KeyCode::Backspace && !ctrl && !alt;
        let open = tab.completion.is_some();
        let settings = &self.completion_settings;
        let due = (typed && !open && settings.auto_open)
            .then(|| Instant::now() + settings.auto_open_delay);
        self.tabs.active_mut().completion_due = due;
        if open && (typed || erased) {
            self.refresh_list(true);
        } else if open {
            self.close_list(w.tab);
        }
    }

    /// Text pasted into the active tab's editor: it closes the list and
    /// never opens it.
    pub(super) fn completion_after_paste(&mut self, tab_id: u64) {
        self.close_list(tab_id);
    }

    /// When [`App::poll_timers`] next has something to do: the list's
    /// auto-open, or the end of its "no suggestions" line. The main loop
    /// waits no longer than that for an event.
    pub fn next_wakeup(&self) -> Option<Instant> {
        let tab = self.tabs.active();
        let empty = tab
            .completion
            .as_ref()
            .filter(|l| l.items.is_empty())
            .and_then(|l| l.empty_until);
        tab.completion_due.into_iter().chain(empty).min()
    }

    /// Runs what is due at `now`: the "no suggestions" line goes away, and
    /// the list opens by itself once the delay after the last key typed
    /// is over (when there is something to show). The main loop calls it
    /// with every tick; tests pass the instant.
    pub fn poll_timers(&mut self, now: Instant) {
        let tab = self.tabs.active_mut();
        let empty_over = tab
            .completion
            .as_ref()
            .is_some_and(|l| l.items.is_empty() && l.empty_until.is_none_or(|t| t <= now));
        if empty_over {
            tab.completion = None;
        }
        if tab.completion_due.is_some_and(|d| d <= now) {
            tab.completion_due = None;
            if tab.completion.is_none() && self.completion_keys_active() {
                self.open_list(false);
            }
        }
    }

    /// After every event: the list closes and its auto-open is dropped
    /// where the editor no longer takes the completion keys (another tab,
    /// the focus elsewhere, a modal, out of vim's insert mode); the
    /// snippet of a tab left ends, as does the active one's once vim left
    /// insert mode, the cursor left the snippet or its expansion was undone
    /// ([`SnippetSession::after_edit`], which also copies the active
    /// placeholder to its mirrors).
    pub(super) fn sync_completion(&mut self) {
        let active = self.tabs.active().id;
        let left: Vec<u64> = self
            .tabs
            .iter()
            .filter(|t| {
                t.id != active
                    && (t.completion.is_some() || t.completion_due.is_some() || t.snippet.is_some())
            })
            .map(|t| t.id)
            .collect();
        for id in left {
            self.close_list(id);
            self.end_snippet(id);
        }
        if !self.completion_keys_active() {
            self.close_list(active);
        }
        let out_of_insert =
            self.keymap == Keymap::Vim && self.tabs.active().vim.mode() != Mode::Insert;
        let tab = self.tabs.active_mut();
        let over = match tab.snippet.as_mut() {
            Some(s) => out_of_insert || !s.after_edit(&mut tab.buffer),
            None => false,
        };
        if over {
            self.end_snippet(active);
        }
    }

    /// Closes tab `tab_id`'s list and drops its auto-open.
    fn close_list(&mut self, tab_id: u64) {
        if let Some(tab) = self.tabs.get_mut(tab_id) {
            tab.completion = None;
            tab.completion_due = None;
        }
    }

    /// Ends the snippet being filled in on tab `tab_id`, if any. With the
    /// vim keymap, the insert's recording resumes and records the snippet's
    /// final text as the edit `.` repeats.
    pub(super) fn end_snippet(&mut self, tab_id: u64) {
        let vim = self.keymap == Keymap::Vim;
        let Some(tab) = self.tabs.get_mut(tab_id) else {
            return;
        };
        let Some(session) = tab.snippet.take() else {
            return;
        };
        let (before, after) = std::mem::take(&mut tab.snippet_replaced);
        if vim {
            let (text, cursor) = session.final_text(&tab.buffer);
            tab.vim.set_recording_paused(false);
            tab.vim.record_edit(before, after, &text, cursor);
        }
        session.end(&mut tab.buffer);
    }

    /// The context at the cursor of tab `tab_id`, as if the selection (a
    /// snippet placeholder) were already typed over, and what `Enter` and
    /// `Tab` would replace, in chars of the buffer (the selection
    /// included).
    fn analyze_at(&self, tab_id: u64) -> Option<Analyzed> {
        let tab = self.tabs.get(tab_id)?;
        let dialect = self.tab_dialect(tab_id).unwrap_or(Dialect::Generic);
        let buf = &tab.buffer;
        let cursor = buf.char_index(buf.cursor());
        let (sel_start, sel_end) = match buf.selection() {
            Some((a, b)) => (buf.char_index(a), buf.char_index(b)),
            None => (cursor, cursor),
        };
        let cut = buf.byte_offset(buf.pos_at_char(sel_start));
        let cut_end = buf.byte_offset(buf.pos_at_char(sel_end));
        let mut text = buf.text();
        text.replace_range(cut..cut_end, "");
        let stmt = statement_range(&text, cut, dialect);
        let context = analyze(&text[stmt.clone()], cut - stmt.start, dialect);
        // Bytes of the statement → chars of the buffer: the same before the
        // selection, shifted past it after (an end at the cursor takes the
        // selection in).
        let stmt_char = buf.char_index(buf.pos_at_byte(stmt.start));
        let selected = sel_end - sel_start;
        let to_char = |b: usize, end: bool| {
            let b = (stmt.start + b).min(text.len());
            let mut c = stmt_char + text.get(stmt.start..b).map_or(0, |s| s.chars().count());
            if c > sel_start || (end && c == sel_start) {
                c += selected;
            }
            c
        };
        let range = |r: Range<usize>| to_char(r.start, false)..to_char(r.end, true);
        let enter = range(replace_range(&context, false));
        let tab_range = range(replace_range(&context, true));
        Some(Analyzed {
            context,
            dialect,
            enter,
            tab: tab_range,
            cursor,
        })
    }

    /// The completion list at the cursor of tab `tab_id` (`manual`: asked
    /// for with `Ctrl+Space`), with the state of the metadata behind it:
    /// the worst of the schemas it needs and, for a context that needs
    /// names, of the search path they come from.
    fn compute_completion(&self, tab_id: u64, manual: bool) -> Option<Computed> {
        let analyzed = self.analyze_at(tab_id)?;
        let catalog = self.completion_catalog(tab_id);
        let view = catalog
            .as_ref()
            .map(|(key, path)| Catalog::new(&self.cache, key, path.as_deref()));
        let ctx = &analyzed.context;
        let mut completion = complete(&Request {
            context: ctx,
            catalog: view.as_ref(),
            snippets: &self.snippets,
            dialect: analyzed.dialect,
            keyword_case: self.completion_settings.keyword_case,
            manual,
        });
        let names = !matches!(ctx.kind, ContextKind::None | ContextKind::Keyword { .. });
        if let (Some((key, _)), true) = (&catalog, names) {
            let path = path_status(self.completion_search_path_state(key));
            if severity(path) > severity(completion.status) {
                completion.status = path;
            }
        }
        let schemas = view
            .as_ref()
            .map_or_else(Vec::new, |c| named_schemas(ctx, c));
        Some(Computed {
            completion,
            schemas,
            key: catalog.map(|(key, _)| key),
            analyzed,
        })
    }

    /// Loads the schemas `c` names that did not load: quietly, or as the
    /// user's own request after `Ctrl+Space` (`manual`).
    fn ensure_named_schemas(&mut self, c: &Computed, manual: bool) {
        let Some(key) = &c.key else {
            return;
        };
        let trigger = if manual {
            Trigger::Explicit
        } else {
            Trigger::Implicit
        };
        for s in &c.schemas {
            self.ensure_schema(key, s, trigger);
        }
    }

    /// Opens the active tab's list at its cursor: by itself after typing
    /// (only with something to offer, and never when the one item is what
    /// was typed), or asked for (`manual`), when an empty list shows "no
    /// suggestions" for a moment and metadata that needed a login or
    /// failed is loaded again, explicitly (dialogs may come up).
    fn open_list(&mut self, manual: bool) {
        let tab_id = self.tabs.active().id;
        self.close_list(tab_id);
        let Some(c) = self.compute_completion(tab_id, manual) else {
            return;
        };
        let items = &c.completion.items;
        if !manual {
            let fits = c.analyzed.context.kind != ContextKind::None;
            let typed = &c.analyzed.context.prefix.text;
            let nothing_to_add =
                matches!(items.as_slice(), [only] if only.label.eq_ignore_ascii_case(typed));
            if !fits || items.is_empty() || nothing_to_add {
                return;
            }
        }
        self.ensure_named_schemas(&c, manual);
        let status = c.completion.status;
        if manual && matches!(status, MetaStatus::NeedsLogin | MetaStatus::Failed) {
            self.ensure_completion_metadata(tab_id, Trigger::Explicit);
        }
        let empty = c.completion.items.is_empty();
        let state = CompletionState {
            items: c.completion.items,
            status,
            replace_start: c.analyzed.enter.start,
            manual,
            empty_until: empty.then(|| Instant::now() + EMPTY_FOR),
            ..CompletionState::default()
        };
        if let Some(tab) = self.tabs.get_mut(tab_id) {
            tab.completion = Some(state);
        }
    }

    /// Computes the active tab's open list again: after a key typed in it
    /// (`typed`: the best item is selected again, and the list closes once
    /// the cursor went back past where the name started or, unless asked
    /// for, nothing is left), or once metadata arrived (the selected item
    /// stays selected; an empty list asked for keeps its "no suggestions").
    pub(super) fn refresh_list(&mut self, typed: bool) {
        let tab_id = self.tabs.active().id;
        let Some((manual, start)) = self
            .tabs
            .active()
            .completion
            .as_ref()
            .map(|l| (l.manual, l.replace_start))
        else {
            return;
        };
        let Some(c) = self.compute_completion(tab_id, manual) else {
            self.close_list(tab_id);
            return;
        };
        let fits = c.analyzed.context.kind != ContextKind::None;
        let gone_back = typed && c.analyzed.cursor < start;
        if gone_back || (!manual && (!fits || c.completion.items.is_empty())) {
            self.close_list(tab_id);
            return;
        }
        if typed {
            self.ensure_named_schemas(&c, false);
        }
        let Some(list) = self
            .tabs
            .get_mut(tab_id)
            .and_then(|t| t.completion.as_mut())
        else {
            return;
        };
        let empty = c.completion.items.is_empty();
        if typed {
            list.items = Vec::new();
            list.selected = 0;
            list.scroll = 0;
        }
        list.replace_items(c.completion.items, c.completion.status);
        list.replace_start = c.analyzed.enter.start;
        if !empty {
            list.empty_until = None;
        } else if typed || list.empty_until.is_none() {
            list.empty_until = Some(Instant::now() + EMPTY_FOR);
        }
    }

    /// `Enter` (`tab` false) or `Tab` on the open list: the selected item
    /// replaces the typed prefix (with `Tab`, the rest of the name too).
    /// With the standard keymap this is an undo step of its own; with vim
    /// it is part of the insert, recorded for `.`. A snippet item expands.
    /// `false` (the list closed, the key going on) when nothing is
    /// selected.
    fn accept_item(&mut self, tab: bool) -> bool {
        let tab_id = self.tabs.active().id;
        let item = self
            .tabs
            .active()
            .completion
            .as_ref()
            .and_then(CompletionState::selected_item)
            .cloned();
        self.close_list(tab_id);
        let (Some(item), Some(a)) = (item, self.analyze_at(tab_id)) else {
            return false;
        };
        let range = if tab { a.tab } else { a.enter };
        match item.insertion {
            Insertion::Text { text, cursor } => {
                let vim = self.keymap == Keymap::Vim;
                let Some(t) = self.tabs.get_mut(tab_id) else {
                    return true;
                };
                t.buffer
                    .replace_chars(range.start, range.end, &text, range.start + cursor);
                if vim {
                    let before = a.cursor.saturating_sub(range.start);
                    let after = range.end.saturating_sub(a.cursor);
                    t.vim.record_edit(before, after, &text, cursor);
                }
            }
            Insertion::Snippet(prefix) => {
                self.expand_snippet(tab_id, range, a.cursor, &prefix);
            }
        }
        true
    }

    /// `Tab` with the list closed and no snippet being filled in: when the
    /// name right before the cursor (with none after it) is a snippet's
    /// prefix, where the list offers snippets, the snippet expands; `false`
    /// otherwise (the `Tab` indents).
    fn expand_typed_snippet(&mut self, tab_id: u64) -> bool {
        let Some(tab) = self.tabs.get(tab_id) else {
            return false;
        };
        if tab.buffer.selection().is_some() {
            return false;
        }
        let Some(a) = self.analyze_at(tab_id) else {
            return false;
        };
        let p = &a.context.prefix;
        let offered = matches!(
            a.context.kind,
            ContextKind::Keyword { .. }
                | ContextKind::Expression {
                    clause: Clause::Other,
                    ..
                }
        );
        if !offered || p.text.is_empty() || p.quote.is_some() || !p.qualifier.is_empty() {
            return false;
        }
        if a.enter != a.tab || self.snippets.get(&p.text, a.dialect).is_none() {
            return false;
        }
        let prefix = p.text.clone();
        self.expand_snippet(tab_id, a.enter, a.cursor, &prefix)
    }

    /// Expands the snippet `prefix` over the chars `range` of tab
    /// `tab_id` (the cursor at `cursor`), ending the snippet being filled
    /// in first: its lines after the first take the indentation of the line
    /// it starts on, and `\t` the tab's indent unit. With vim, the insert's
    /// recording pauses until the snippet ends (see
    /// [`App::end_snippet`]). `false` when no such snippet exists.
    fn expand_snippet(
        &mut self,
        tab_id: u64,
        range: Range<usize>,
        cursor: usize,
        prefix: &str,
    ) -> bool {
        let dialect = self.tab_dialect(tab_id).unwrap_or(Dialect::Generic);
        let Some(body) = self.snippets.get(prefix, dialect).map(|s| s.body.clone()) else {
            return false;
        };
        self.end_snippet(tab_id);
        let vim = self.keymap == Keymap::Vim;
        let Some(tab) = self.tabs.get_mut(tab_id) else {
            return false;
        };
        let line = tab.buffer.pos_at_char(range.start).line;
        let indent: String = tab
            .buffer
            .line(line)
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect();
        let unit = if tab.settings.indent_tabs {
            "\t".to_string()
        } else {
            " ".repeat(tab.settings.indent_size.max(1))
        };
        let body = body.instantiate(&indent, &unit);
        tab.snippet_replaced = (
            cursor.saturating_sub(range.start),
            range.end.saturating_sub(cursor),
        );
        let session = SnippetSession::start(&mut tab.buffer, range, &body);
        let finished = session.finished();
        tab.snippet = Some(session);
        if vim {
            tab.vim.set_recording_paused(true);
        }
        // No placeholder: over at once.
        if finished {
            self.end_snippet(tab_id);
        }
        true
    }
}
