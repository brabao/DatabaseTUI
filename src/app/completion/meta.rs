//! Completion metadata: loading each tab's search path and schemas, and the
//! fields of the MongoDB collection a statement names, through the metadata
//! workers, and the `ensure_*` entry points.

use std::collections::{BTreeSet, HashSet};

use super::Trigger;
use crate::app::dbpanel::Asker;
use crate::app::App;
use crate::config::connections::{ConnectionConfig, ConnectionParams};
use crate::db::types::{DriverKind, StatementKind, TxMode};
use crate::db::worker::{MetadataRequest, MetadataResponse, RunKind, TxOp};
use crate::db::DbError;
use crate::i18n::{tr, trf, Msg};
use crate::lang::{classify, language_for, tokenize, Language, TokenKind};
use crate::metadata::{default_database, has_database_level, Catalog, LoadState, MetaKey};
use crate::sql::complete::MetaStatus;
use crate::sql::Dialect;
use crate::ui::statusbar::MessageLevel;

/// Which loads that did not complete are started again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Retry {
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
pub(in crate::app) struct KeyLoad {
    /// How far the search path has loaded: on MySQL and MariaDB, where
    /// it is the tab's database, loaded at once, or with the list of
    /// databases when the tab has none; `None` until asked.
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
    /// Likewise for the sampled collections, by (database, collection).
    fields_conn_failed: HashSet<(String, String)>,
    /// The sampled collections that stopped for want of a connection, or
    /// needed a login, and that typing may ask for again: something
    /// connected since. They keep their state until then.
    fields_again: HashSet<(String, String)>,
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
    pub(in crate::app) fn completion_after_pick(&mut self, tab_id: u64) {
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

    /// Samples the fields of MongoDB collection `collection` of `database`
    /// for completion in tab `tab_id`, on `key`, unless they loaded or are
    /// loading. What failed or needed a login keeps its state until it is
    /// asked for again: by an explicit load, or by typing once a connection
    /// is back, when it failed for want of one. It is the request the tree
    /// sends when the collection is opened, to the same worker, and both
    /// read the same answer: a collection is sampled once, whoever asks
    /// first.
    ///
    /// A sample reads the person's documents, so nothing is asked, whatever
    /// the `trigger`, for a collection that is not in the list loaded (a
    /// name being typed), nor while the tab's session connects or after it
    /// was lost. Only an explicit load may start the metadata worker for a
    /// sample (which goes once it connects): typing needs it connected.
    pub(super) fn ensure_fields(
        &mut self,
        tab_id: u64,
        key: &MetaKey,
        (database, collection): (&str, &str),
        trigger: Trigger,
    ) {
        let explicit = trigger == Trigger::Explicit;
        let sample = (database.to_string(), collection.to_string());
        let again = |l: &KeyLoad| l.fields_again.contains(&sample);
        let asks = match self.cache.detail_state(key, database, collection) {
            None => true,
            Some(LoadState::Pending | LoadState::Loaded) => false,
            Some(LoadState::NeedsLogin | LoadState::Failed(_)) => {
                explicit || self.completion_loads.get(key).is_some_and(again)
            }
        };
        let connected = self.meta.get(key).is_some_and(|w| w.connected);
        let open = self
            .tabs
            .get(tab_id)
            .is_some_and(|tab| !tab.connecting && !tab.session_down);
        if !asks || !open || !(explicit || connected) || !self.lists(key, database, collection) {
            return;
        }
        let load = self.completion_loads.entry(key.clone()).or_default();
        load.fields_conn_failed.remove(&sample);
        load.fields_again.remove(&sample);
        if !connected {
            load.ask_password = true;
            load.explicit = true;
        }
        let (schema, table) = sample;
        let request = MetadataRequest::Table { schema, table };
        if self.send_meta(key, request, Asker::Completion, explicit) {
            self.cache
                .set_detail_state(key, database, collection, LoadState::Pending);
        }
    }

    /// Whether the list of `database`'s collections loaded, with
    /// `collection` in it.
    fn lists(&self, key: &MetaKey, database: &str, collection: &str) -> bool {
        self.cache.schema_state(key, database) == Some(&LoadState::Loaded)
            && Catalog::new(&self.cache, key, None).lists(database, collection)
    }

    /// Why a collection that is listed was never sampled, for the list of
    /// tab `tab_id`: its connection opens, was lost, or needs an explicit
    /// load (see [`App::ensure_fields`]). `None` when it was sampled, or is
    /// not listed.
    pub(super) fn unsampled_status(
        &self,
        tab_id: u64,
        key: &MetaKey,
        (database, collection): (&str, &str),
    ) -> Option<MetaStatus> {
        let asked = self.cache.detail_state(key, database, collection).is_some();
        if asked || !self.lists(key, database, collection) {
            return None;
        }
        let tab = self.tabs.get(tab_id)?;
        let worker_connecting = self.meta.get(key).is_some_and(|w| !w.connected);
        Some(if tab.connecting {
            MetaStatus::Loading
        } else if tab.session_down {
            MetaStatus::Failed
        } else if worker_connecting {
            MetaStatus::Loading
        } else {
            MetaStatus::NeedsLogin
        })
    }

    /// A connection may be there now: the samples of `key` that stopped for
    /// want of one are asked for again when next needed (see
    /// [`App::ensure_fields`]). Those the server refused are not.
    fn retry_lost_fields(&mut self, key: &MetaKey) {
        let Some(load) = self.completion_loads.get_mut(key) else {
            return;
        };
        let lost = &load.fields_conn_failed;
        let retried = self
            .cache
            .details_where(key, |c, s| Retry::Login.allows(s, lost.contains(c)));
        load.fields_again = retried.into_iter().collect();
    }

    /// Whether the tabs of connection `conn` give completion its catalog:
    /// on MySQL, MariaDB and MongoDB the schema level of the metadata is
    /// the database, and a tab's database is its search path (see
    /// [`App::completion_catalog`]). The one place that says which kinds
    /// those are. `false` for a connection that is not saved.
    pub(in crate::app) fn catalog_from_tab(&self, conn: &str) -> bool {
        self.store.get(conn).is_some_and(|c| {
            matches!(
                c.kind,
                DriverKind::Mysql | DriverKind::Mariadb | DriverKind::Mongodb
            )
        })
    }

    /// The metadata key completion uses for tab `tab_id`, and its search
    /// path when the tab gives it: on MySQL, MariaDB and MongoDB, the
    /// tab's database (the session's, else the one picked, else the
    /// connection's default; on MongoDB, else `test`, where the shell's
    /// `db` points, so the path is never empty); elsewhere `None` (the
    /// server's search path is loaded). `None` without a connection.
    pub fn completion_catalog(&self, tab_id: u64) -> Option<(MetaKey, Option<Vec<String>>)> {
        let tab = self.tabs.get(tab_id)?;
        let cfg = self.store.get(tab.connection_id.as_deref()?)?;
        if self.catalog_from_tab(&cfg.id) {
            // The connection's default database until the tab picks or
            // uses one, as the driver connects to it.
            let default = match &cfg.params {
                ConnectionParams::Network { database, .. } => {
                    database.clone().filter(|d| !d.is_empty())
                }
                ConnectionParams::Sqlite { .. } => None,
            };
            let mongo_default = (cfg.kind == DriverKind::Mongodb)
                .then(|| crate::db::mongo::DEFAULT_DATABASE.to_string());
            let database = tab
                .use_pending()
                .cloned()
                .or_else(|| tab.session_database.clone())
                .or_else(|| tab.database.clone())
                .or(default)
                .or(mongo_default);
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
    fn load_tab(&mut self, tab_id: u64, interactive: bool, retry: Retry) {
        if let Some((key, path)) = self.completion_catalog(tab_id) {
            self.load_key(&key, path, interactive, retry);
        }
    }

    /// Loads the completion metadata of `key`: what `retry` allows is
    /// started again (in a new generation), then the search path (unless
    /// the tab gives it as `tab_path`), the list of schemas and the
    /// search-path schemas never asked for. An `interactive` load never
    /// waits for a quiet worker still connecting (it takes its place).
    fn load_key(
        &mut self,
        key: &MetaKey,
        tab_path: Option<Vec<String>>,
        interactive: bool,
        retry: Retry,
    ) {
        if self.store.get(&key.conn).is_none() {
            return;
        }
        let from_tab = self.catalog_from_tab(&key.conn);
        let load = self.completion_loads.entry(key.clone()).or_default();
        let fresh = load.path.is_none() && load.schemas.is_empty();
        if retry != Retry::None {
            self.retry_lost_fields(key);
        }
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
        // On MySQL and MariaDB a tab with no database searches the list
        // of databases itself: its path loads with that list.
        let mut list_is_path = false;
        if from_tab {
            match &tab_path {
                Some(p) if p.is_empty() => {
                    if self.cache.schemas(key).is_some() {
                        self.set_path_state(key, LoadState::Loaded);
                    } else {
                        list_is_path = self
                            .completion_loads
                            .get(key)
                            .is_some_and(|l| matches!(l.path, None | Some(LoadState::Pending)));
                        if list_is_path {
                            self.set_path_state(key, LoadState::Pending);
                        }
                    }
                }
                Some(_) => self.set_path_state(key, LoadState::Loaded),
                None => {}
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
        if (fresh || restarted || list_again || list_is_path) && self.cache.schemas(key).is_none() {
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
        self.new_generation(key, interactive, false);
        true
    }

    /// Starts a new generation of `key` (see [`MetadataCache::refresh`]):
    /// what its worker has not answered yet is asked again at the new
    /// generation (older answers are dropped), and every schema
    /// completion tracks that is now loading is asked for again. The
    /// answer about a single table does not depend on the lists: only
    /// after a `ddl`, which may have changed it, is it asked again, and
    /// what loaded or failed of the others forgotten.
    ///
    /// [`MetadataCache::refresh`]: crate::metadata::MetadataCache::refresh
    fn new_generation(&mut self, key: &MetaKey, interactive: bool, ddl: bool) {
        let generation = self.cache.refresh(key);
        if ddl {
            self.cache.forget_details(key);
        }
        let cache = &self.cache;
        let mut stale = Vec::new();
        for a in self.meta_unanswered.entry(key.clone()).or_default() {
            if !cache.takes(key, a.generation, &a.request) {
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
    /// and foreign keys. On MongoDB only the collection names: the key is
    /// marked [`set_tables_only`] and only its tables are asked for. Fields
    /// come from a sample of the documents, taken only of the collection a
    /// statement names (see [`App::ensure_fields`]).
    ///
    /// [`set_tables_only`]: crate::metadata::MetadataCache::set_tables_only
    fn ask_schema(&mut self, key: &MetaKey, schema: &str, interactive: bool) {
        let mongo = self
            .store
            .get(&key.conn)
            .is_some_and(|c| c.kind == DriverKind::Mongodb);
        if mongo {
            self.cache.set_tables_only(key);
        }
        self.cache.set_schema_state(key, schema, LoadState::Pending);
        if let Some(load) = self.completion_loads.get_mut(key) {
            load.schemas.insert(schema.to_string());
        }
        let schema = schema.to_string();
        let tables = MetadataRequest::Tables {
            schema: schema.clone(),
        };
        let requests = if mongo {
            vec![tables]
        } else {
            vec![
                tables,
                MetadataRequest::Columns {
                    schema: schema.clone(),
                },
                MetadataRequest::ForeignKeys { schema },
            ]
        };
        for request in requests {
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
    pub(in crate::app) fn completion_answer(
        &mut self,
        key: &MetaKey,
        request: &MetadataRequest,
        result: &Result<MetadataResponse, DbError>,
    ) {
        let Some(load) = self.completion_loads.get(key) else {
            return;
        };
        // A MongoDB tab's path is never empty: its path never waits on
        // the list of databases (only MySQL and MariaDB get there).
        let from_tab = self.catalog_from_tab(&key.conn);
        let path_pending = load.path == Some(LoadState::Pending);
        match (request, result) {
            (MetadataRequest::SearchPath, Ok(MetadataResponse::SearchPath(path))) if !from_tab => {
                self.set_path_state(key, LoadState::Loaded);
                let interactive = self.meta.get(key).is_some_and(|w| w.interactive);
                let path = path.clone();
                self.ask_new_schemas(key, &path, interactive);
            }
            (MetadataRequest::Schemas, Ok(_)) if from_tab && path_pending => {
                self.set_path_state(key, LoadState::Loaded);
            }
            (MetadataRequest::Schemas, Err(e)) if from_tab && path_pending => {
                let msg = e.localized();
                self.set_path_state(key, LoadState::Failed(msg.clone()));
                let label = self.key_label(key);
                self.note(key, &label, &msg);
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
            (MetadataRequest::Table { schema, table }, Err(e))
                if self.cache.detail_state(key, schema, table) == Some(&LoadState::Pending) =>
            {
                if matches!(e, DbError::ConnectionLost(_)) {
                    // As the worker, which ends now, fails what it never answered.
                    let sample = (schema.clone(), table.clone());
                    if let Some(load) = self.completion_loads.get_mut(key) {
                        load.fields_conn_failed.insert(sample);
                    }
                }
                let msg = e.localized();
                self.cache
                    .set_detail_state(key, schema, table, LoadState::Failed(msg.clone()));
                self.note(key, &format!("{schema}.{table}"), &msg);
            }
            _ => {}
        }
    }

    /// The metadata worker of `key` stopped before answering (it could
    /// not connect, or lost its connection): what completion still waited
    /// for becomes `state`. Not noted in the Output: a run on the
    /// connection reports why it cannot connect.
    pub(in crate::app) fn completion_worker_failed(&mut self, key: &MetaKey, state: &LoadState) {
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
        let samples = self
            .cache
            .details_where(key, |_, s| *s == LoadState::Pending);
        for (schema, table) in &samples {
            self.cache
                .set_detail_state(key, schema, table, state.clone());
        }
        let waited = path || !waiting.is_empty() || !samples.is_empty();
        load.fields_conn_failed.extend(samples);
        // An explicit load reports why it stopped.
        if let (true, true, LoadState::Failed(msg)) = (explicit, waited, state) {
            self.note_connection(key, msg);
        }
    }

    /// The worker of `key` stopped while the tree waited on it too: the
    /// tree reports the failure, so completion's explicit load does not
    /// note it again in the Output.
    pub(in crate::app) fn completion_quiet_failure(&mut self, key: &MetaKey) {
        if let Some(load) = self.completion_loads.get_mut(key) {
            load.explicit = false;
        }
    }

    /// What completion waited for from the worker of `key`, closed
    /// because only completion used it and no open tab is on `key` any
    /// more, is forgotten: the next load of `key` asks for it again.
    /// Whatever loaded stays cached.
    pub(in crate::app) fn completion_worker_released(&mut self, key: &MetaKey) {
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
        let samples = self
            .cache
            .details_where(key, |_, s| *s == LoadState::Pending);
        for (schema, table) in &samples {
            self.cache.forget_detail_state(key, schema, table);
        }
    }

    /// The metadata worker of `key` connected: what needed a login loads
    /// now (a password or tunnel came meanwhile).
    pub(in crate::app) fn completion_worker_connected(&mut self, key: &MetaKey) {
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
    /// `key`: it loads again, now able to ask. So do the `samples` that a
    /// `Ctrl+Space` asked for, by (database, collection), wherever the
    /// cursor is now.
    pub(in crate::app) fn completion_resume(
        &mut self,
        key: &MetaKey,
        samples: &[(String, String)],
    ) {
        let active = self.tabs.active().id;
        let path = match self.completion_catalog(active) {
            Some((k, path)) if k == *key => path,
            _ => None,
        };
        let load = self.completion_loads.entry(key.clone()).or_default();
        load.ask_password = true;
        load.explicit = true;
        self.load_key(key, path, true, Retry::All);
        if self
            .completion_catalog(active)
            .is_some_and(|(k, _)| k == *key)
        {
            for (database, collection) in samples {
                self.ensure_fields(active, key, (database, collection), Trigger::Explicit);
            }
        }
    }

    /// The session of tab `tab_id` connected: its metadata loads quietly,
    /// including what needed a login (its password or tunnel is there
    /// now) and what stopped for want of a connection (the server is
    /// reachable now). Once per `Connected`: a quiet worker that fails
    /// again waits for the next one.
    ///
    /// Typing starts no worker for a sample, so the samples that stopped
    /// have theirs started here.
    pub(in crate::app) fn completion_tab_connected(&mut self, tab_id: u64) {
        self.load_tab(tab_id, false, Retry::Login);
        if let Some((key, _)) = self.completion_catalog(tab_id) {
            let load = self.completion_loads.get(&key);
            if load.is_some_and(|l| !l.fields_again.is_empty()) {
                self.meta_worker(&key, false);
            }
        }
    }

    /// The session of tab `tab_id` moved to another database (MySQL
    /// `USE`): that database loads quietly.
    pub(in crate::app) fn completion_tab_moved(&mut self, tab_id: u64) {
        self.load_tab(tab_id, false, Retry::None);
    }

    /// A DDL statement of tab `tab_id` succeeded: the metadata refreshes
    /// now, or in manual mode once the transaction commits. MySQL and
    /// MariaDB commit DDL implicitly: there it refreshes now in any mode.
    pub(in crate::app) fn after_ddl(&mut self, tab_id: u64) {
        let implicit_commit = self.sql_dialect_of(tab_id) == Some(Dialect::Mysql);
        let Some(tab) = self.tabs.get_mut(tab_id) else {
            return;
        };
        if tab.tx_mode == TxMode::Manual && !implicit_commit {
            tab.ddl_pending = true;
            return;
        }
        self.refresh_completion(tab_id);
    }

    /// The saved configuration of tab `tab_id`'s connection, if it has one
    /// that is still saved.
    fn tab_config(&self, tab_id: u64) -> Option<&ConnectionConfig> {
        let conn = self.tabs.get(tab_id)?.connection_id.as_deref()?;
        self.store.get(conn)
    }

    /// The language of tab `tab_id`'s connection.
    pub(super) fn tab_language(&self, tab_id: u64) -> Option<Language> {
        self.tab_config(tab_id).map(|c| language_for(Some(c)))
    }

    /// The language the tab's text is lexed with: its connection's, or
    /// [`Language::GENERIC`] without one. Every consumer of the tab's token
    /// cache goes through this, so they never disagree (a disagreement
    /// would re-lex the whole file on every key).
    pub(in crate::app) fn language_of(&self, tab_id: u64) -> Language {
        language_for(self.tab_config(tab_id))
    }

    /// The SQL dialect of the tab's language, for the features that only
    /// exist for SQL (formatting, SQL completion, parameters); `None` when
    /// the tab does not speak SQL.
    pub(in crate::app) fn sql_dialect_of(&self, tab_id: u64) -> Option<Dialect> {
        self.language_of(tab_id).sql_dialect()
    }

    /// Whether statement `index` of run `run_id` of tab `tab_id` ends the
    /// transaction, typed as SQL: `COMMIT` (or PostgreSQL's `END`) as a
    /// Commit, `ROLLBACK` (not `ROLLBACK TO` a savepoint) as a Rollback.
    pub(in crate::app) fn typed_tx_end(
        &self,
        tab_id: u64,
        run_id: u64,
        index: usize,
    ) -> Option<TxOp> {
        let lang = self.tab_language(tab_id)?;
        let tab = self.tabs.get(tab_id)?;
        let run = tab
            .pending
            .iter()
            .chain(tab.stale.iter())
            .find(|r| r.run_id == run_id)?;
        // Explaining a COMMIT does not commit.
        if run.kind != RunKind::Query {
            return None;
        }
        let sql = &run.statements.get(index)?.sql;
        if classify(sql, lang) != StatementKind::Transaction {
            return None;
        }
        let words: Vec<String> = tokenize(sql, lang)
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
    pub(in crate::app) fn completion_tx_done(&mut self, tab_id: u64, op: TxOp, ok: bool) {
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
    /// answers replace it. The fields of a collection are sampled again
    /// only when next needed.
    fn refresh_completion(&mut self, tab_id: u64) {
        let Some((key, _)) = self.completion_catalog(tab_id) else {
            return;
        };
        if !self.completion_loads.contains_key(&key) {
            return;
        }
        let interactive = self.meta.get(&key).is_some_and(|w| w.interactive);
        self.new_generation(&key, interactive, true);
        if !self.catalog_from_tab(&key.conn) {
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
    pub(in crate::app) fn reload_editor_metadata(&mut self) {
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
    pub(in crate::app) fn completion_schemas(&self, key: &MetaKey) -> Vec<String> {
        self.completion_loads
            .get(key)
            .map(|l| l.schemas.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// The metadata of `key`, tab `tab_id`'s, was dropped by a reload: it
    /// loads again explicitly, with the schemas completion had `asked`
    /// for (in the generation the reload started: no other refresh).
    pub(in crate::app) fn completion_reloaded(
        &mut self,
        tab_id: u64,
        key: &MetaKey,
        asked: Vec<String>,
    ) {
        self.ensure_completion_metadata(tab_id, Trigger::Explicit);
        for schema in asked {
            if self.cache.schema_state(key, &schema).is_none() {
                self.ask_schema(key, &schema, true);
            }
        }
    }
}
