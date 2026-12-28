//! Databases panel: a lazily loaded tree of connections, (PostgreSQL)
//! databases, schemas, tables and their columns, keys and indexes.
//!
//! The tree never talks to a database. Expanding a node without cached data
//! returns the [`MetadataRequest`] the app must send, and the [`MetaKey`]
//! of the metadata worker it goes to; the answer comes back through
//! [`DbTree::on_metadata`].
//!
//! PostgreSQL goes connection -> database -> schema: expanding the
//! connection lists its databases (asked to its default database's
//! worker, the default listed first and marked `*`), and each database has
//! its own worker. MySQL, MariaDB and SQLite go connection -> schema.
//! MongoDB goes connection -> database (its schema level) -> collection,
//! whose folders are its sampled fields and its indexes (no keys folder).

use std::cell::Cell;
use std::collections::{HashMap, HashSet};

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Widget};

use crossterm::event::KeyEvent;

use crate::app::layout::Focus;
use crate::app::nav::{half, Nav, NavInput};
use crate::config::connections::{group_key, sections, ConnectionConfig};
use crate::db::worker::{MetadataRequest, MetadataResponse};
use crate::db::DbError;
use crate::fuzzy::{fold, with_ancestors};
use crate::i18n::{tr, trf, Msg};
use crate::metadata::{default_database, has_database_level, MetaKey, MetadataCache};
use crate::ui::hit::{follow, HitMap, Target};
use crate::ui::icons::{glyph, Icon, IconSet};
use crate::ui::input_line::{InputOutcome, LineInput};
use crate::ui::theme::{engine_color, folder_color, Theme};

/// A table sub-folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FolderKind {
    /// The table's columns (a MongoDB collection's sampled fields).
    Columns,
    /// Primary and foreign keys.
    Keys,
    /// Indexes.
    Indexes,
}

/// The selected row of the tree, summed up (see
/// [`DbTree::selection`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeSelection {
    /// The rows shown.
    pub rows: usize,
    /// The selected row's node, if it is one.
    pub key: Option<NodeKey>,
    /// The connection and database of the selected row.
    pub meta: Option<MetaKey>,
}

/// Identity of an expandable tree node.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum NodeKey {
    /// A group of saved connections (its [`group_key`]).
    Group(String),
    /// A saved connection.
    Conn(String),
    /// A database of a connection (engines with a database level).
    Database {
        /// Connection id.
        conn: String,
        /// Database name.
        database: String,
    },
    /// A schema of a connection.
    Schema {
        /// Connection id.
        conn: String,
        /// Database the schema is in (`None` without a database level).
        database: Option<String>,
        /// Schema name.
        schema: String,
    },
    /// A table or view.
    Table {
        /// Connection id.
        conn: String,
        /// Database the table is in (`None` without a database level).
        database: Option<String>,
        /// Schema name.
        schema: String,
        /// Table name.
        table: String,
    },
    /// A folder under a table.
    Folder {
        /// Connection id.
        conn: String,
        /// Database the table is in (`None` without a database level).
        database: Option<String>,
        /// Schema name.
        schema: String,
        /// Table name.
        table: String,
        /// Which folder.
        folder: FolderKind,
    },
}

impl NodeKey {
    /// How deep the node sits (0 for a connection).
    fn depth(&self) -> usize {
        match self {
            NodeKey::Group(_) | NodeKey::Conn(_) => 0,
            NodeKey::Database { .. } => 1,
            NodeKey::Schema { .. } => 2,
            NodeKey::Table { .. } => 3,
            NodeKey::Folder { .. } => 4,
        }
    }

    /// The connection the node is or is in; `None` for a group.
    fn conn(&self) -> Option<&str> {
        match self {
            NodeKey::Group(_) => None,
            NodeKey::Conn(c)
            | NodeKey::Database { conn: c, .. }
            | NodeKey::Schema { conn: c, .. }
            | NodeKey::Table { conn: c, .. }
            | NodeKey::Folder { conn: c, .. } => Some(c),
        }
    }

    /// The database the node is in, or is (`None` for a connection, and
    /// under engines without a database level).
    fn database(&self) -> Option<&str> {
        match self {
            NodeKey::Group(_) | NodeKey::Conn(_) => None,
            NodeKey::Database { database, .. } => Some(database),
            NodeKey::Schema { database, .. }
            | NodeKey::Table { database, .. }
            | NodeKey::Folder { database, .. } => database.as_deref(),
        }
    }

    /// The schema the node is or is in (`None` above the schema level).
    fn schema(&self) -> Option<&str> {
        match self {
            NodeKey::Group(_) | NodeKey::Conn(_) | NodeKey::Database { .. } => None,
            NodeKey::Schema { schema, .. }
            | NodeKey::Table { schema, .. }
            | NodeKey::Folder { schema, .. } => Some(schema),
        }
    }

    /// Whether the node belongs to the metadata worker of `key`.
    fn in_scope(&self, key: &MetaKey) -> bool {
        self.conn() == Some(key.conn.as_str()) && self.database() == key.database.as_deref()
    }
}

/// One visible line of the tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeRow {
    /// Node identity; `None` for leaves (columns, keys, indexes).
    pub key: Option<NodeKey>,
    /// Nesting level, 0 for connections.
    pub depth: usize,
    /// Display text.
    pub label: String,
    /// Marker drawn before the label (may be empty).
    pub icon: &'static str,
    /// Whether the node can be expanded.
    pub expandable: bool,
    /// Whether the node is currently expanded.
    pub expanded: bool,
    /// Whether metadata for the node is being loaded.
    pub loading: bool,
    /// Last load error of the node.
    pub error: Option<String>,
}

/// What the user asked the app to do from the Databases panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DbTreeAction {
    /// Nothing to do.
    None,
    /// Send this request to the metadata worker of `key`.
    Request {
        /// The worker: connection and database.
        key: MetaKey,
        /// Request to send.
        request: MetadataRequest,
    },
    /// Open the new-connection form, in this group (the group of the
    /// selected row).
    NewConnection(Option<String>),
    /// Edit this connection.
    Edit(String),
    /// Confirm and delete this connection.
    Delete(String),
    /// Drop cached metadata and reload it: of a whole connection
    /// (`database: None`) or of one of its databases.
    Reload(MetaKey),
}

struct TreeLine {
    row: TreeRow,
    /// The connection the row is or is in (`None` for a group row).
    conn: Option<String>,
    /// The display name of the group the row is or is in.
    group: Option<String>,
    /// The database the row is in (`None` for connections and under
    /// engines without a database level).
    database: Option<String>,
}

/// Stable identity of a visible row, so the selection survives rows being
/// inserted or removed above it. Leaves are identified by their parent node
/// and label.
#[derive(Debug, Clone, PartialEq, Eq)]
enum RowId {
    Node(NodeKey),
    Leaf { parent: NodeKey, label: String },
}

fn row_id(lines: &[TreeLine], i: usize) -> RowId {
    let row = &lines[i].row;
    match &row.key {
        Some(k) => RowId::Node(k.clone()),
        None => RowId::Leaf {
            // A leaf is always preceded by its folder node.
            parent: lines[..i]
                .iter()
                .rev()
                .find_map(|l| l.row.key.clone())
                .unwrap_or_else(|| match &lines[i].conn {
                    Some(c) => NodeKey::Conn(c.clone()),
                    None => NodeKey::Group(String::new()),
                }),
            label: row.label.clone(),
        },
    }
}

/// Expansion, loading and selection state of the Databases tree.
#[derive(Debug, Default)]
pub struct DbTree {
    connections: Vec<ConnectionConfig>,
    expanded: HashSet<NodeKey>,
    loading: HashSet<NodeKey>,
    errors: HashMap<NodeKey, String>,
    /// Identity of the selected row; the index below is only the fallback
    /// used when that row disappears.
    selected_id: Option<RowId>,
    selected: usize,
    /// The filter input (`/`): only the loaded rows matching it and their
    /// ancestors are shown.
    pub filter: Option<LineInput>,
    /// First row shown by the last frame (kept so a click does not make
    /// the list jump).
    top: Cell<usize>,
}

impl DbTree {
    /// The engine of connection `id`, when it is in the tree.
    pub fn kind_of(&self, id: &str) -> Option<crate::db::types::DriverKind> {
        self.connections.iter().find(|c| c.id == id).map(|c| c.kind)
    }

    /// Whether the connection follows a Docker container.
    pub fn docker_of(&self, id: &str) -> bool {
        self.connections
            .iter()
            .any(|c| c.id == id && c.docker().is_some())
    }

    /// Replaces the connection list, forgetting state of removed connections.
    pub fn set_connections(&mut self, conns: &[ConnectionConfig]) {
        self.connections = conns.to_vec();
        let live: HashSet<&str> = self.connections.iter().map(|c| c.id.as_str()).collect();
        let groups: HashSet<String> = self
            .connections
            .iter()
            .filter_map(|c| c.group.as_deref().map(group_key))
            .collect();
        let keep = |k: &NodeKey| match (k, k.conn()) {
            (NodeKey::Group(g), _) => groups.contains(g),
            (_, Some(c)) => live.contains(c),
            (_, None) => false,
        };
        self.expanded.retain(|k| keep(k));
        self.loading.retain(|k| keep(k));
        self.errors.retain(|k, _| keep(k));
    }

    /// Forgets expansion, loading and errors of a connection (used on reload).
    pub fn reset_conn(&mut self, conn: &str) {
        self.expanded.retain(|k| k.conn() != Some(conn));
        self.loading.retain(|k| k.conn() != Some(conn));
        self.errors.retain(|k, _| k.conn() != Some(conn));
    }

    /// Forgets expansion, loading and errors of one database of a
    /// connection and everything under it (used on reload).
    pub fn reset_database(&mut self, conn: &str, database: &str) {
        let inside = |k: &NodeKey| k.conn() == Some(conn) && k.database() == Some(database);
        self.expanded.retain(|k| !inside(k));
        self.loading.retain(|k| !inside(k));
        self.errors.retain(|k, _| !inside(k));
    }

    fn config(&self, conn: &str) -> Option<&ConnectionConfig> {
        self.connections.iter().find(|c| c.id == conn)
    }

    /// Whether connection `conn` has a database level in the tree.
    fn has_level(&self, conn: &str) -> bool {
        self.config(conn).is_some_and(has_database_level)
    }

    /// The tree node a metadata request to the worker of `key` loads, if
    /// it loads one.
    fn request_node(&self, key: &MetaKey, request: &MetadataRequest) -> Option<NodeKey> {
        let conn = key.conn.clone();
        let database = key.database.clone();
        Some(match request {
            MetadataRequest::Databases if self.has_level(&conn) => NodeKey::Conn(conn),
            MetadataRequest::Schemas => match database {
                Some(database) if self.has_level(&conn) => NodeKey::Database { conn, database },
                _ => NodeKey::Conn(conn),
            },
            MetadataRequest::Tables { schema } => NodeKey::Schema {
                conn,
                database,
                schema: schema.clone(),
            },
            MetadataRequest::Table { schema, table } => NodeKey::Table {
                conn,
                database,
                schema: schema.clone(),
                table: table.clone(),
            },
            MetadataRequest::Databases
            | MetadataRequest::ForeignKeys { .. }
            | MetadataRequest::SearchPath
            | MetadataRequest::Columns { .. } => return None,
        })
    }

    /// Index of the selected row among [`rows`](Self::rows), following the
    /// selected node when rows are inserted or removed.
    pub fn selected_index(&self, cache: &MetadataCache) -> usize {
        self.resolve(&self.lines(cache))
    }

    fn resolve(&self, lines: &[TreeLine]) -> usize {
        let last = lines.len().saturating_sub(1);
        self.selected_id
            .as_ref()
            .and_then(|id| (0..lines.len()).find(|&i| &row_id(lines, i) == id))
            .unwrap_or_else(|| self.selected.min(last))
    }

    fn commit(&mut self, lines: &[TreeLine], idx: usize) {
        self.selected = idx;
        self.selected_id = (idx < lines.len()).then(|| row_id(lines, idx));
    }

    /// Visible rows, top to bottom.
    pub fn rows(&self, cache: &MetadataCache) -> Vec<TreeRow> {
        self.lines(cache).into_iter().map(|l| l.row).collect()
    }

    fn node(&self, key: NodeKey, depth: usize, label: String, icon: &'static str) -> TreeRow {
        TreeRow {
            depth,
            label,
            icon,
            expandable: true,
            expanded: self.expanded.contains(&key),
            loading: self.loading.contains(&key),
            error: self.errors.get(&key).cloned(),
            key: Some(key),
        }
    }

    fn leaf(depth: usize, label: String, icon: &'static str) -> TreeRow {
        TreeRow {
            key: None,
            depth,
            label,
            icon,
            expandable: false,
            expanded: false,
            loading: false,
            error: None,
        }
    }

    /// The visible lines, narrowed by the filter when there is one.
    fn lines(&self, cache: &MetadataCache) -> Vec<TreeLine> {
        let Some(f) = self.filter.as_ref().filter(|f| !f.text.is_empty()) else {
            return self.all_lines(cache, false);
        };
        // Filtering looks into collapsed groups too.
        let all = self.all_lines(cache, true);
        let needle = fold(&f.text);
        let mut matched: Vec<bool> = all
            .iter()
            .map(|l| fold(&l.row.label).contains(&needle))
            .collect();
        // A matched group shows its connections.
        let mut in_matched_group = false;
        for (i, l) in all.iter().enumerate() {
            match &l.row.key {
                Some(NodeKey::Group(_)) => in_matched_group = matched[i],
                _ if l.row.depth == 0 => in_matched_group = false,
                Some(NodeKey::Conn(_)) if in_matched_group => matched[i] = true,
                _ => {}
            }
        }
        let depths: Vec<usize> = all.iter().map(|l| l.row.depth).collect();
        let keep = with_ancestors(&depths, &matched);
        all.into_iter()
            .zip(keep)
            .filter_map(|(l, k)| k.then_some(l))
            .collect()
    }

    /// Starts (or resumes) editing the filter.
    pub fn begin_filter(&mut self) {
        match self.filter.as_mut() {
            Some(f) => f.editing = true,
            None => {
                self.filter = Some(LineInput {
                    text: String::new(),
                    editing: true,
                })
            }
        }
    }

    /// Feeds a key to the filter while it is being edited; `true` when it
    /// was used. `Esc` clears the filter.
    pub fn filter_key(&mut self, k: &KeyEvent, cache: &MetadataCache) -> bool {
        let Some(f) = self.filter.as_mut() else {
            return false;
        };
        match f.key(k) {
            InputOutcome::NotHandled => false,
            InputOutcome::Edited => {
                self.select_first_match(cache);
                true
            }
            InputOutcome::Submitted => true,
            InputOutcome::Cancelled => {
                self.clear_filter();
                true
            }
        }
    }

    /// Ends the editing of the filter keeping its text.
    pub fn stop_filter(&mut self) {
        if let Some(f) = self.filter.as_mut() {
            f.editing = false;
        }
    }

    /// Whether the filter is being edited.
    pub fn filtering(&self) -> bool {
        self.filter.as_ref().is_some_and(|f| f.editing)
    }

    /// Drops the filter; the selected row stays selected, its group
    /// expanded so that it stays in view.
    pub fn clear_filter(&mut self) {
        self.filter = None;
        let node = match &self.selected_id {
            Some(RowId::Node(k)) | Some(RowId::Leaf { parent: k, .. }) => k,
            None => return,
        };
        let group = node
            .conn()
            .and_then(|c| self.config(c))
            .and_then(|c| c.group.as_deref())
            .map(group_key);
        if let Some(g) = group {
            self.expanded.insert(NodeKey::Group(g));
        }
    }

    /// Expands the group of connection `conn`, if it is in one.
    pub fn expand_group_of(&mut self, conn: &str) {
        if let Some(g) = self.config(conn).and_then(|c| c.group.as_deref()) {
            self.expanded.insert(NodeKey::Group(group_key(g)));
        }
    }

    /// Opens the group of connection `conn` and selects its row (after a
    /// save, so the connection does not vanish into a closed folder).
    pub fn reveal_conn(&mut self, conn: &str) {
        self.expand_group_of(conn);
        self.selected_id = Some(RowId::Node(NodeKey::Conn(conn.to_string())));
    }

    /// The display name of the group the selected row is or is in.
    pub fn selected_group(&self, cache: &MetadataCache) -> Option<String> {
        let lines = self.lines(cache);
        lines
            .get(self.resolve(&lines))
            .and_then(|l| l.group.clone())
    }

    /// Selects the first row that matches the filter itself (not just an
    /// ancestor of a match).
    fn select_first_match(&mut self, cache: &MetadataCache) {
        let lines = self.lines(cache);
        let needle = self
            .filter
            .as_ref()
            .map_or_else(String::new, |f| fold(&f.text));
        let idx = if needle.is_empty() {
            self.resolve(&lines)
        } else {
            lines
                .iter()
                .position(|l| fold(&l.row.label).contains(&needle))
                .unwrap_or_else(|| self.resolve(&lines))
        };
        self.commit(&lines, idx);
    }

    /// Every line the tree shows; with `filtering`, the connections of
    /// collapsed groups too.
    fn all_lines(&self, cache: &MetadataCache, filtering: bool) -> Vec<TreeLine> {
        let mut out = Vec::new();
        for section in sections(&self.connections) {
            let Some(name) = section.name else {
                for i in section.members {
                    self.conn_lines(&mut out, cache, &self.connections[i], 0, None);
                }
                continue;
            };
            let gkey = NodeKey::Group(group_key(&name));
            let open = self.expanded.contains(&gkey);
            out.push(TreeLine {
                row: self.node(gkey, 0, name.clone(), ""),
                conn: None,
                group: Some(name.clone()),
                database: None,
            });
            if open || filtering {
                for i in section.members {
                    self.conn_lines(&mut out, cache, &self.connections[i], 1, Some(&name));
                }
            }
        }
        out
    }

    /// The lines of connection `c` at nesting `base`, in group `group`.
    fn conn_lines(
        &self,
        out: &mut Vec<TreeLine>,
        cache: &MetadataCache,
        c: &ConnectionConfig,
        base: usize,
        group: Option<&str>,
    ) {
        let first = out.len();
        let ckey = NodeKey::Conn(c.id.clone());
        let icon = if c.production { "●" } else { "" };
        let open = self.expanded.contains(&ckey);
        out.push(TreeLine {
            row: self.node(ckey, base, c.name.clone(), icon),
            conn: Some(c.id.clone()),
            group: None,
            database: None,
        });
        if open {
            if !has_database_level(c) {
                self.schema_lines(out, cache, &MetaKey::new(&c.id, None), base + 1);
            } else if let Some(dbs) = cache.databases(&c.id) {
                for (db, default) in databases_in_order(dbs, default_database(c).as_deref()) {
                    let dkey = NodeKey::Database {
                        conn: c.id.clone(),
                        database: db.to_owned(),
                    };
                    let open = self.expanded.contains(&dkey);
                    let label = if default {
                        format!("{db} *")
                    } else {
                        db.to_owned()
                    };
                    out.push(TreeLine {
                        row: self.node(dkey, base + 1, label, ""),
                        conn: Some(c.id.clone()),
                        group: None,
                        database: Some(db.to_owned()),
                    });
                    if open {
                        self.schema_lines(out, cache, &MetaKey::new(&c.id, Some(db)), base + 2);
                    }
                }
            }
        }
        for l in &mut out[first..] {
            l.group = group.map(str::to_owned);
        }
    }

    /// The schemas of the worker of `key` (at nesting `depth`) and, as far
    /// as they are expanded, their tables and table folders.
    fn schema_lines(
        &self,
        out: &mut Vec<TreeLine>,
        cache: &MetadataCache,
        key: &MetaKey,
        depth: usize,
    ) {
        let Some(schemas) = cache.schemas(key) else {
            return;
        };
        // A MongoDB collection has no foreign keys, and its `_id` is
        // already marked among the fields: no keys folder.
        let mongo = self.kind_of(&key.conn) == Some(crate::db::types::DriverKind::Mongodb);
        let folders: &[FolderKind] = if mongo {
            &[FolderKind::Columns, FolderKind::Indexes]
        } else {
            &[FolderKind::Columns, FolderKind::Keys, FolderKind::Indexes]
        };
        let mut push = |row: TreeRow| {
            out.push(TreeLine {
                row,
                conn: Some(key.conn.clone()),
                group: None,
                database: key.database.clone(),
            })
        };
        for s in schemas {
            let skey = NodeKey::Schema {
                conn: key.conn.clone(),
                database: key.database.clone(),
                schema: s.name.clone(),
            };
            let open = self.expanded.contains(&skey);
            push(self.node(skey, depth, s.name.clone(), ""));
            let Some(tables) = cache.tables(key, &s.name).filter(|_| open) else {
                continue;
            };
            for t in tables {
                let tkey = NodeKey::Table {
                    conn: key.conn.clone(),
                    database: key.database.clone(),
                    schema: s.name.clone(),
                    table: t.name.clone(),
                };
                let open = self.expanded.contains(&tkey);
                let label = match t.kind {
                    crate::db::types::TableType::Table => t.name.clone(),
                    crate::db::types::TableType::View => {
                        format!("{} {}", t.name, tr(Msg::ViewSuffix))
                    }
                };
                push(self.node(tkey, depth + 1, label, ""));
                let Some(detail) = cache.table(key, &s.name, &t.name).filter(|_| open) else {
                    continue;
                };
                // The schema's columns, when loaded, are as fresh as the
                // table's description or fresher.
                let columns = cache
                    .columns(key, &s.name, &t.name)
                    .unwrap_or(&detail.columns);
                for &folder in folders {
                    let fkey = NodeKey::Folder {
                        conn: key.conn.clone(),
                        database: key.database.clone(),
                        schema: s.name.clone(),
                        table: t.name.clone(),
                        folder,
                    };
                    let open = self.expanded.contains(&fkey);
                    let name = match folder {
                        FolderKind::Columns if mongo => tr(Msg::FolderFields),
                        FolderKind::Columns => tr(Msg::FolderColumns),
                        FolderKind::Keys => tr(Msg::FolderKeys),
                        FolderKind::Indexes => tr(Msg::FolderIndexes),
                    };
                    push(self.node(fkey, depth + 2, name.to_string(), ""));
                    if !open {
                        continue;
                    }
                    for (label, icon) in folder_leaves(folder, detail, columns) {
                        push(Self::leaf(depth + 3, label, icon));
                    }
                }
            }
        }
    }

    /// Expands or collapses a node. Expanding a node whose data is not in
    /// `cache` returns the worker to ask (connection and database) and the
    /// request to send, and marks the node as loading.
    pub fn toggle(
        &mut self,
        key: &NodeKey,
        cache: &MetadataCache,
    ) -> Option<(MetaKey, MetadataRequest)> {
        if self.expanded.remove(key) {
            return None;
        }
        self.expanded.insert(key.clone());
        let (meta, request) = self.node_load(key, cache)?;
        let request = request?;
        if !self.loading.insert(key.clone()) {
            return None; // already requested
        }
        self.errors.remove(key);
        Some((meta, request))
    }

    /// The worker that loads what node `key` shows (connection and
    /// database) and the request to send it when `cache` lacks it; `None`
    /// for a folder (its data comes with its table).
    fn node_load(
        &self,
        key: &NodeKey,
        cache: &MetadataCache,
    ) -> Option<(MetaKey, Option<MetadataRequest>)> {
        Some(match key {
            NodeKey::Conn(c) => match self.config(c) {
                Some(cfg) if has_database_level(cfg) => (
                    MetaKey::home(cfg),
                    cache
                        .databases(c)
                        .is_none()
                        .then_some(MetadataRequest::Databases),
                ),
                _ => {
                    let meta = MetaKey::new(c, None);
                    let missing = cache.schemas(&meta).is_none();
                    (meta, missing.then_some(MetadataRequest::Schemas))
                }
            },
            NodeKey::Database { conn, database } => {
                let meta = MetaKey::new(conn, Some(database));
                let missing = cache.schemas(&meta).is_none();
                (meta, missing.then_some(MetadataRequest::Schemas))
            }
            NodeKey::Schema {
                conn,
                database,
                schema,
            } => {
                let meta = MetaKey::new(conn, database.as_deref());
                let missing = cache.tables(&meta, schema).is_none();
                let request = MetadataRequest::Tables {
                    schema: schema.clone(),
                };
                (meta, missing.then_some(request))
            }
            NodeKey::Table {
                conn,
                database,
                schema,
                table,
            } => {
                let meta = MetaKey::new(conn, database.as_deref());
                let missing = cache.table(&meta, schema, table).is_none();
                let request = MetadataRequest::Table {
                    schema: schema.clone(),
                    table: table.clone(),
                };
                (meta, missing.then_some(request))
            }
            NodeKey::Group(_) | NodeKey::Folder { .. } => return None,
        })
    }

    /// Whether the tree uses the metadata worker of `key`: a node it
    /// serves (a table folder: its table's) is expanded or loading.
    pub fn uses(&self, key: &MetaKey, cache: &MetadataCache) -> bool {
        self.expanded
            .iter()
            .chain(self.loading.iter())
            .any(|n| match self.node_load(n, cache) {
                Some((meta, _)) => meta == *key,
                None => n.in_scope(key),
            })
    }

    /// The cache of `key` was dropped without touching the tree: the
    /// expanded nodes the worker of `key` serves load again (marked as
    /// loading); returns the requests to send it. Nothing is expanded or
    /// collapsed.
    pub fn reask(&mut self, key: &MetaKey, cache: &MetadataCache) -> Vec<MetadataRequest> {
        let mut nodes: Vec<NodeKey> = self.expanded.iter().cloned().collect();
        nodes.sort_by_key(|n| n.depth());
        let mut requests = Vec::new();
        for node in nodes {
            let Some((meta, Some(request))) = self.node_load(&node, cache) else {
                continue;
            };
            if meta != *key || !self.loading.insert(node.clone()) {
                continue;
            }
            self.errors.remove(&node);
            requests.push(request);
        }
        requests
    }

    /// Records the outcome of a metadata request to the worker of `key`.
    ///
    /// Success clears the node's loading flag (the data itself lives in the
    /// [`MetadataCache`]). A failure is attached to that node only, which is
    /// collapsed again so that expanding retries.
    pub fn on_metadata(
        &mut self,
        key: &MetaKey,
        request: &MetadataRequest,
        result: &Result<MetadataResponse, DbError>,
    ) {
        let Some(key) = self.request_node(key, request) else {
            return;
        };
        self.loading.remove(&key);
        match result {
            Ok(_) => {
                self.errors.remove(&key);
            }
            Err(e) => {
                self.expanded.remove(&key);
                self.errors.insert(key, e.localized());
            }
        }
    }

    /// Forgets a request that will not be answered (its connection was
    /// given up): the node stops loading and collapses, without an error,
    /// so expanding it asks again.
    pub fn abandon(&mut self, key: &MetaKey, request: &MetadataRequest) {
        if let Some(key) = self.request_node(key, request) {
            self.loading.remove(&key);
            self.expanded.remove(&key);
        }
    }

    /// Marks the metadata worker of `key` as failed (it could not connect,
    /// or lost its connection): its nodes stop loading, and the error goes
    /// on its database node, or on the connection when the worker serves
    /// the whole connection (no database level) or was listing its
    /// databases.
    pub fn set_meta_error(&mut self, key: &MetaKey, message: String) {
        let conn = NodeKey::Conn(key.conn.clone());
        let listing = self.loading.contains(&conn)
            && self.config(&key.conn).map(MetaKey::home).as_ref() == Some(key);
        let node = match &key.database {
            Some(db) if self.has_level(&key.conn) && !listing => NodeKey::Database {
                conn: key.conn.clone(),
                database: db.clone(),
            },
            _ => conn,
        };
        self.loading.retain(|k| !k.in_scope(key));
        self.loading.remove(&node);
        self.expanded.remove(&node);
        self.errors.insert(node, message);
    }

    /// Moves the selection by `delta`, clamped to the visible rows.
    pub fn move_selection(&mut self, delta: isize, cache: &MetadataCache) {
        let lines = self.lines(cache);
        let max = lines.len().saturating_sub(1) as isize;
        let idx = (self.resolve(&lines) as isize + delta).clamp(0, max) as usize;
        self.commit(&lines, idx);
    }

    fn select_parent(&mut self, lines: &[TreeLine], idx: usize) {
        let Some(depth) = lines.get(idx).map(|l| l.row.depth) else {
            return;
        };
        if let Some(i) = lines[..idx].iter().rposition(|l| l.row.depth < depth) {
            self.commit(lines, i);
        }
    }

    /// Expands or collapses the selected node (Enter), with the metadata
    /// request to send when expanding needs one.
    pub fn toggle_selected(&mut self, cache: &MetadataCache) -> DbTreeAction {
        let lines = self.lines(cache);
        let idx = self.resolve(&lines);
        self.commit(&lines, idx);
        let key = lines.get(idx).and_then(|l| l.row.key.clone());
        self.toggle_action(key.as_ref(), cache)
    }

    fn toggle_action(&mut self, key: Option<&NodeKey>, cache: &MetadataCache) -> DbTreeAction {
        match key.and_then(|k| self.toggle(k, cache)) {
            Some((key, request)) => DbTreeAction::Request { key, request },
            None => DbTreeAction::None,
        }
    }

    /// The selected row as the panel's buttons need it, from one pass over
    /// the lines: how many rows there are, its node and its metadata key
    /// (as [`Self::selected_meta_key`]).
    pub fn selection(&self, cache: &MetadataCache) -> TreeSelection {
        let lines = self.lines(cache);
        let line = lines.get(self.resolve(&lines));
        TreeSelection {
            rows: lines.len(),
            key: line.and_then(|l| l.row.key.clone()),
            meta: line.and_then(|l| {
                l.conn
                    .as_ref()
                    .map(|c| MetaKey::new(c, l.database.as_deref()))
            }),
        }
    }

    /// Id of the connection the selected row belongs to.
    pub fn selected_conn(&self, cache: &MetadataCache) -> Option<String> {
        let lines = self.lines(cache);
        let idx = self.resolve(&lines);
        lines.get(idx).and_then(|l| l.conn.clone())
    }

    /// The schema the selected row is or is in (a leaf's: its folder's);
    /// `None` above the schema level.
    pub fn selected_schema(&self, cache: &MetadataCache) -> Option<String> {
        let lines = self.lines(cache);
        if lines.is_empty() {
            return None;
        }
        let key = match row_id(&lines, self.resolve(&lines)) {
            RowId::Node(k) => k,
            RowId::Leaf { parent, .. } => parent,
        };
        key.schema().map(str::to_string)
    }

    /// The connection and database the selected row belongs to
    /// (`database: None` on a connection row and under engines without a
    /// database level): what `Reload` reloads.
    pub fn selected_meta_key(&self, cache: &MetadataCache) -> Option<MetaKey> {
        let lines = self.lines(cache);
        let idx = self.resolve(&lines);
        lines.get(idx).and_then(|l| {
            l.conn
                .as_ref()
                .map(|c| MetaKey::new(c, l.database.as_deref()))
        })
    }

    /// Applies a navigation move; `page` is the number of visible rows.
    /// `Right` expands a collapsed node; `Left` collapses an expanded node
    /// or goes to the parent.
    pub fn nav(&mut self, n: NavInput, cache: &MetadataCache, page: usize) -> DbTreeAction {
        let lines = self.lines(cache);
        let idx = self.resolve(&lines);
        let last = lines.len().saturating_sub(1);
        let count = n.count.max(1);
        let down = |k: usize| idx.saturating_add(k.saturating_mul(count)).min(last);
        let up = |k: usize| idx.saturating_sub(k.saturating_mul(count));
        let target = match n.nav {
            Nav::Up => up(1),
            Nav::Down => down(1),
            Nav::PageUp => up(page.max(1)),
            Nav::PageDown => down(page.max(1)),
            Nav::HalfPageUp => up(half(page)),
            Nav::HalfPageDown => down(half(page)),
            Nav::Home | Nav::Top | Nav::FirstRow => 0,
            Nav::End | Nav::Bottom | Nav::LastRow => last,
            Nav::Row(r) => r.saturating_sub(1).min(last),
            Nav::Right => {
                self.commit(&lines, idx);
                let sel = lines.get(idx);
                if sel.is_some_and(|l| l.row.expandable && !l.row.expanded) {
                    let key = sel.and_then(|l| l.row.key.clone());
                    return self.toggle_action(key.as_ref(), cache);
                }
                return DbTreeAction::None;
            }
            Nav::Left => {
                self.commit(&lines, idx);
                let sel = lines.get(idx);
                if sel.is_some_and(|l| l.row.expanded) {
                    let key = sel.and_then(|l| l.row.key.clone());
                    return self.toggle_action(key.as_ref(), cache);
                }
                self.select_parent(&lines, idx);
                return DbTreeAction::None;
            }
        };
        self.commit(&lines, target);
        DbTreeAction::None
    }
}

/// Widget drawing the Databases panel.
pub struct DbTreePanel<'a> {
    /// State to render.
    pub state: &'a DbTree,
    /// Metadata the tree draws from.
    pub cache: &'a MetadataCache,
    /// Whether the panel has focus.
    pub focused: bool,
    /// Color theme.
    pub theme: &'a Theme,
    /// The icon set of the rows.
    pub set: IconSet,
    /// Where the rows register their mouse targets, when asked to.
    pub hits: Option<&'a mut HitMap>,
}

/// The icon of row `r` of `tree` in `set` (spec §9.2) and its color: the
/// connection's engine, a database, a schema's folder; none for the rest
/// and in the `none` set.
fn row_icon(tree: &DbTree, set: IconSet, r: &TreeRow) -> Option<(&'static str, Option<Color>)> {
    let nerd = set == IconSet::Nerd;
    let (icon, color) = match r.key.as_ref()? {
        NodeKey::Conn(id) => {
            let kind = tree.kind_of(id)?;
            (Icon::Engine(kind), engine_color(kind).filter(|_| nerd))
        }
        NodeKey::Database { .. } => (Icon::Database, None),
        NodeKey::Group(_) | NodeKey::Schema { .. } => {
            let icon = if r.expanded {
                Icon::FolderOpen
            } else {
                Icon::FolderClosed
            };
            (icon, nerd.then(folder_color))
        }
        _ => return None,
    };
    glyph(set, icon).map(|g| (g, color))
}

impl Widget for DbTreePanel<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let t = self.theme;
        let s = self.state;
        let text = s.filter.as_ref().map_or("", |f| f.text.as_str());
        let title = if text.is_empty() {
            format!(" {} ", tr(Msg::DbTreeTitle))
        } else {
            format!(" {} /{} ", tr(Msg::DbTreeTitle), text)
        };
        let border = if self.focused {
            t.border_focused
        } else {
            t.border
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(border))
            .title(Span::styled(title, Style::default().fg(t.accent)));
        let mut inner = block.inner(area);
        block.render(area, buf);
        if inner.height == 0 || inner.width == 0 {
            return;
        }
        // While editing, the last line is the filter input.
        if s.filtering() {
            let line = Rect::new(inner.x, inner.y + inner.height - 1, inner.width, 1);
            Line::styled(format!("/{text}▏"), Style::default().fg(t.accent)).render(line, buf);
            inner.height -= 1;
            if inner.height == 0 {
                return;
            }
        }
        let rows = s.rows(self.cache);
        if rows.is_empty() {
            Line::styled(tr(Msg::DbTreeEmpty), Style::default().fg(t.dim)).render(inner, buf);
            return;
        }
        let selected = s.selected_index(self.cache);
        let h = inner.height as usize;
        let mut hits = self.hits;
        let offset = follow(s.top.get(), selected, h, rows.len());
        s.top.set(offset);
        for (y, (i, r)) in rows.iter().enumerate().skip(offset).take(h).enumerate() {
            let marker = match (r.expandable, r.expanded) {
                (false, _) => "  ",
                (true, true) => "▾ ",
                (true, false) => "▸ ",
            };
            let base = if r.key.is_some() { t.accent } else { t.text };
            let mut spans = vec![Span::styled(
                format!("{}{}", "  ".repeat(r.depth), marker),
                Style::default().fg(t.dim),
            )];
            if !r.icon.is_empty() {
                let color = if r.icon == "●" {
                    t.production
                } else {
                    t.text
                };
                spans.push(Span::styled(
                    format!("{} ", r.icon),
                    Style::default().fg(color),
                ));
            }
            if let Some((icon, color)) = row_icon(s, self.set, r) {
                spans.push(Span::styled(
                    format!("{icon} "),
                    Style::default().fg(color.unwrap_or(t.text)),
                ));
            }
            let mut style = Style::default().fg(base);
            if matches!(r.key, Some(NodeKey::Conn(_))) {
                style = style.add_modifier(Modifier::BOLD);
            }
            spans.push(Span::styled(r.label.clone(), style));
            if let Some(NodeKey::Conn(id)) = &r.key {
                if let Some(g) = glyph(self.set, Icon::Docker).filter(|_| s.docker_of(id)) {
                    spans.push(Span::styled(format!(" {g}"), Style::default().fg(t.dim)));
                }
            }
            if r.loading {
                spans.push(Span::styled(
                    format!(" {}", tr(Msg::DbTreeLoading)),
                    Style::default().fg(t.dim),
                ));
            }
            if let Some(e) = &r.error {
                spans.push(Span::styled(
                    format!(" ✗ {e}"),
                    Style::default().fg(t.error),
                ));
            }
            let rect = Rect::new(inner.x, inner.y + y as u16, inner.width, 1);
            let mut line = Line::from(spans);
            if i == selected && self.focused {
                buf.set_style(rect, Style::default().bg(t.selection_bg));
                line = line.style(Style::default().bg(t.selection_bg));
            }
            line.render(rect, buf);
            if let Some(hits) = hits.as_deref_mut() {
                hits.push(rect, Target::TreeRow(Focus::Databases, i));
                if r.expandable {
                    let x = inner
                        .x
                        .saturating_add(u16::try_from(r.depth * 2).unwrap_or(0));
                    let marker = Rect::new(x, rect.y, 2, 1).intersection(rect);
                    hits.push(marker, Target::TreeMarker(Focus::Databases, i));
                }
            }
        }
    }
}

/// The databases in tree order: the default one (when listed) first,
/// flagged, then the others as listed.
fn databases_in_order<'a>(dbs: &'a [String], default: Option<&str>) -> Vec<(&'a str, bool)> {
    let is_default = |d: &str| Some(d) == default;
    dbs.iter()
        .filter(|d| is_default(d))
        .chain(dbs.iter().filter(|d| !is_default(d)))
        .map(|d| (d.as_str(), is_default(d)))
        .collect()
}

/// The rows of a table folder: `columns` are the table's (from its
/// description `d` or its schema's columns), the rest comes from `d`.
fn folder_leaves(
    folder: FolderKind,
    d: &crate::db::types::TableDetail,
    columns: &[crate::db::types::ColumnInfo],
) -> Vec<(String, &'static str)> {
    match folder {
        FolderKind::Columns => columns
            .iter()
            .map(|c| {
                (
                    format!("{}  {}", c.name, c.type_name),
                    if c.primary_key { "🔑" } else { "" },
                )
            })
            .collect(),
        FolderKind::Keys => {
            let pk: Vec<&str> = columns
                .iter()
                .filter(|c| c.primary_key)
                .map(|c| c.name.as_str())
                .collect();
            let mut v = Vec::new();
            if !pk.is_empty() {
                v.push((format!("PK ({})", pk.join(", ")), "🔑"));
            }
            for fk in &d.foreign_keys {
                v.push((
                    format!(
                        "FK {} → {}.{}",
                        fk.from_columns.join(", "),
                        fk.to_table,
                        fk.to_columns.join(", ")
                    ),
                    "",
                ));
            }
            v
        }
        FolderKind::Indexes => d
            .indexes
            .iter()
            .map(|i| {
                let mut label = format!("{} ({})", i.name, i.columns.join(", "));
                if i.unique {
                    label.push(' ');
                    label.push_str(tr(Msg::IndexUnique));
                }
                if let Some(secs) = i.ttl_seconds {
                    label.push(' ');
                    label.push_str(&trf(Msg::IndexTtl, &[("secs", &secs)]));
                }
                if i.partial {
                    label.push(' ');
                    label.push_str(tr(Msg::IndexPartial));
                }
                (label, "")
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::connections::{ConnectionConfig, ConnectionParams, TxDefault};
    use crate::db::types::*;
    use crate::db::worker::{MetadataRequest, MetadataResponse};
    use crate::db::DbError;
    use crate::i18n::{self, tr, trf, Locale, Msg};
    use crate::metadata::{MetaKey, MetadataCache};

    fn conn() -> ConnectionConfig {
        ConnectionConfig {
            id: "c1".into(),
            name: "Local".into(),
            group: None,
            kind: DriverKind::Sqlite,
            production: false,
            transactions: TxDefault::Default,
            ai_notice_accepted: false,
            ai_notice_accepted_for: Vec::new(),
            params: ConnectionParams::Sqlite {
                path: "x.db".into(),
            },
        }
    }

    fn mk() -> MetaKey {
        MetaKey::new("c1", None)
    }

    fn ckey() -> NodeKey {
        NodeKey::Conn("c1".into())
    }
    fn skey() -> NodeKey {
        NodeKey::Schema {
            conn: "c1".into(),
            database: None,
            schema: "main".into(),
        }
    }
    fn tkey() -> NodeKey {
        NodeKey::Table {
            conn: "c1".into(),
            database: None,
            schema: "main".into(),
            table: "orders".into(),
        }
    }
    fn fkey(folder: FolderKind) -> NodeKey {
        NodeKey::Folder {
            conn: "c1".into(),
            database: None,
            schema: "main".into(),
            table: "orders".into(),
            folder,
        }
    }

    fn info(name: &str, kind: TableType) -> TableInfo {
        TableInfo {
            schema: "main".into(),
            name: name.into(),
            kind,
            partition_of: None,
        }
    }

    fn orders() -> TableDetail {
        TableDetail {
            table: info("orders", TableType::Table),
            columns: vec![
                ColumnInfo {
                    name: "id".into(),
                    type_name: "INTEGER".into(),
                    nullable: false,
                    primary_key: true,
                    generated: false,
                },
                ColumnInfo {
                    name: "customer_id".into(),
                    type_name: "INTEGER".into(),
                    nullable: false,
                    primary_key: false,
                    generated: false,
                },
            ],
            indexes: vec![IndexInfo {
                name: "idx_orders_customer".into(),
                columns: vec!["customer_id".into()],
                unique: false,
                ..Default::default()
            }],
            foreign_keys: vec![ForeignKey {
                name: None,
                from_schema: "main".into(),
                from_table: "orders".into(),
                from_columns: vec!["customer_id".into()],
                to_schema: "main".into(),
                to_table: "customers".into(),
                to_columns: vec!["id".into()],
            }],
        }
    }

    fn feed(tree: &mut DbTree, cache: &mut MetadataCache, resp: MetadataResponse) {
        cache.apply(&mk(), 0, resp.clone());
        let req = match &resp {
            MetadataResponse::Schemas(_) => MetadataRequest::Schemas,
            MetadataResponse::Tables { schema, .. } => MetadataRequest::Tables {
                schema: schema.clone(),
            },
            _ => unreachable!("test helper"),
        };
        tree.on_metadata(&mk(), &req, &Ok(resp));
    }

    fn labels(tree: &DbTree, cache: &MetadataCache) -> Vec<String> {
        tree.rows(cache).into_iter().map(|r| r.label).collect()
    }

    #[test]
    fn tree_expand_requests_schemas_then_tables() {
        i18n::init(Locale::PtBr);
        let mut tree = DbTree::default();
        let mut cache = MetadataCache::default();
        tree.set_connections(&[conn()]);
        assert_eq!(
            tree.toggle(&ckey(), &cache),
            Some((mk(), MetadataRequest::Schemas))
        );
        assert!(tree.rows(&cache)[0].loading);
        feed(
            &mut tree,
            &mut cache,
            MetadataResponse::Schemas(vec![SchemaInfo {
                name: "main".into(),
            }]),
        );
        let rows = tree.rows(&cache);
        assert!(!rows[0].loading);
        assert_eq!((rows[1].label.as_str(), rows[1].depth), ("main", 1));
        assert_eq!(
            tree.toggle(&skey(), &cache),
            Some((
                mk(),
                MetadataRequest::Tables {
                    schema: "main".into()
                }
            ))
        );
    }

    #[test]
    fn tree_table_folders() {
        i18n::init(Locale::PtBr);
        let mut tree = DbTree::default();
        let mut cache = MetadataCache::default();
        tree.set_connections(&[conn()]);
        cache.apply(
            &mk(),
            0,
            MetadataResponse::Schemas(vec![SchemaInfo {
                name: "main".into(),
            }]),
        );
        cache.apply(
            &mk(),
            0,
            MetadataResponse::Tables {
                schema: "main".into(),
                tables: vec![info("orders", TableType::Table), info("v", TableType::View)],
            },
        );
        cache.apply(&mk(), 0, MetadataResponse::Table(orders()));
        for k in [
            ckey(),
            skey(),
            tkey(),
            fkey(FolderKind::Columns),
            fkey(FolderKind::Keys),
            fkey(FolderKind::Indexes),
        ] {
            assert_eq!(tree.toggle(&k, &cache), None);
        }
        let l = labels(&tree, &cache);
        assert!(l.contains(&"customer_id  INTEGER".to_string()), "{l:?}");
        assert!(l.contains(&"PK (id)".to_string()), "{l:?}");
        assert!(
            l.contains(&"FK customer_id → customers.id".to_string()),
            "{l:?}"
        );
        assert!(
            l.contains(&"idx_orders_customer (customer_id)".to_string()),
            "{l:?}"
        );
        assert!(l.contains(&format!("v {}", tr(Msg::ViewSuffix))), "{l:?}");
        assert!(
            l.contains(&tr(Msg::FolderColumns).to_string())
                && l.contains(&tr(Msg::FolderKeys).to_string())
                && l.contains(&tr(Msg::FolderIndexes).to_string())
        );
    }

    #[test]
    fn tree_columns_come_from_schema_columns() {
        i18n::init(Locale::PtBr);
        let mut tree = DbTree::default();
        let mut cache = MetadataCache::default();
        tree.set_connections(&[conn()]);
        let schemas = MetadataResponse::Schemas(vec![SchemaInfo {
            name: "main".into(),
        }]);
        cache.apply(&mk(), 0, schemas);
        let tables = MetadataResponse::Tables {
            schema: "main".into(),
            tables: vec![info("orders", TableType::Table)],
        };
        cache.apply(&mk(), 0, tables);
        cache.apply(&mk(), 0, MetadataResponse::Table(orders()));
        for k in [
            ckey(),
            skey(),
            tkey(),
            fkey(FolderKind::Columns),
            fkey(FolderKind::Keys),
        ] {
            assert_eq!(tree.toggle(&k, &cache), None);
        }
        let before = labels(&tree, &cache);
        // The same columns from `Columns`: the tree does not change.
        let columns = |extra: &[ColumnInfo]| MetadataResponse::Columns {
            schema: "main".into(),
            columns: vec![TableColumns {
                table: "orders".into(),
                columns: orders().columns.into_iter().chain(extra.to_vec()).collect(),
            }],
        };
        cache.apply(&mk(), 0, columns(&[]));
        assert_eq!(labels(&tree, &cache), before);
        // A newer list of columns wins over the table's description.
        let note = ColumnInfo {
            name: "note".into(),
            type_name: "TEXT".into(),
            nullable: true,
            primary_key: false,
            generated: false,
        };
        cache.apply(&mk(), 0, columns(&[note]));
        let l = labels(&tree, &cache);
        assert!(l.contains(&"note  TEXT".to_string()), "{l:?}");
        assert!(l.contains(&"PK (id)".to_string()), "{l:?}");
        assert_eq!(l.len(), before.len() + 1, "{l:?}");
    }

    #[test]
    fn tree_expanding_table_without_detail_requests_it() {
        let mut tree = DbTree::default();
        let mut cache = MetadataCache::default();
        tree.set_connections(&[conn()]);
        cache.apply(
            &mk(),
            0,
            MetadataResponse::Schemas(vec![SchemaInfo {
                name: "main".into(),
            }]),
        );
        cache.apply(
            &mk(),
            0,
            MetadataResponse::Tables {
                schema: "main".into(),
                tables: vec![info("orders", TableType::Table)],
            },
        );
        tree.toggle(&ckey(), &cache);
        tree.toggle(&skey(), &cache);
        assert_eq!(
            tree.toggle(&tkey(), &cache),
            Some((
                mk(),
                MetadataRequest::Table {
                    schema: "main".into(),
                    table: "orders".into()
                }
            ))
        );
    }

    #[test]
    fn tree_error_shown_on_node() {
        let mut tree = DbTree::default();
        let cache = MetadataCache::default();
        tree.set_connections(&[conn()]);
        tree.toggle(&ckey(), &cache);
        tree.on_metadata(
            &mk(),
            &MetadataRequest::Schemas,
            &Err(DbError::Connect("no such file".into())),
        );
        let rows = tree.rows(&cache);
        assert!(!rows[0].loading);
        // Localized like every other database error, not the English Display.
        let want = trf(Msg::ConnectFailed, &[("msg", &"no such file")]);
        assert_eq!(rows[0].error.as_deref(), Some(want.as_str()));
    }

    #[test]
    fn cached_expand_makes_no_request() {
        let mut tree = DbTree::default();
        let mut cache = MetadataCache::default();
        tree.set_connections(&[conn()]);
        assert!(tree.toggle(&ckey(), &cache).is_some());
        feed(
            &mut tree,
            &mut cache,
            MetadataResponse::Schemas(vec![SchemaInfo {
                name: "main".into(),
            }]),
        );
        assert_eq!(tree.toggle(&ckey(), &cache), None); // collapse
        assert_eq!(labels(&tree, &cache), vec!["Local"]);
        assert_eq!(tree.toggle(&ckey(), &cache), None); // expand from cache
        assert_eq!(labels(&tree, &cache), vec!["Local", "main"]);
    }

    #[test]
    fn production_connection_is_marked() {
        let mut c = conn();
        c.production = true;
        let mut tree = DbTree::default();
        tree.set_connections(&[c]);
        let rows = tree.rows(&MetadataCache::default());
        assert_eq!(rows[0].icon, "●");
    }

    #[test]
    fn selection_targets_and_toggle() {
        let mut tree = DbTree::default();
        let cache = MetadataCache::default();
        assert_eq!(tree.selected_conn(&cache), None);
        assert_eq!(tree.toggle_selected(&cache), DbTreeAction::None);
        tree.set_connections(&[conn()]);
        assert_eq!(tree.selected_conn(&cache), Some("c1".into()));
        assert_eq!(
            tree.toggle_selected(&cache),
            DbTreeAction::Request {
                key: mk(),
                request: MetadataRequest::Schemas
            }
        );
    }

    #[test]
    fn nav_expands_and_collapses() {
        let mut tree = DbTree::default();
        let mut cache = MetadataCache::default();
        tree.set_connections(&[conn()]);
        cache.apply(
            &mk(),
            0,
            MetadataResponse::Schemas(vec![SchemaInfo {
                name: "main".into(),
            }]),
        );
        cache.apply(
            &mk(),
            0,
            MetadataResponse::Tables {
                schema: "main".into(),
                tables: vec![info("orders", TableType::Table), info("v", TableType::View)],
            },
        );
        let go = |tree: &mut DbTree, nav: Nav| tree.nav(NavInput::once(nav), &cache, 10);
        let sel = |tree: &DbTree| tree.rows(&cache)[tree.selected_index(&cache)].key.clone();
        // Right on the collapsed connection expands it (from the cache).
        assert_eq!(go(&mut tree, Nav::Right), DbTreeAction::None);
        assert_eq!(tree.rows(&cache).len(), 2);
        // Right on an expanded node does nothing more.
        assert_eq!(go(&mut tree, Nav::Right), DbTreeAction::None);
        assert_eq!(tree.rows(&cache).len(), 2);
        go(&mut tree, Nav::Down);
        assert_eq!(sel(&tree), Some(skey()));
        go(&mut tree, Nav::Right);
        assert_eq!(tree.rows(&cache).len(), 4);
        go(&mut tree, Nav::Down);
        assert_eq!(sel(&tree), Some(tkey()));
        // Right on a table without detail asks for it.
        assert_eq!(
            go(&mut tree, Nav::Right),
            DbTreeAction::Request {
                key: mk(),
                request: MetadataRequest::Table {
                    schema: "main".into(),
                    table: "orders".into()
                }
            }
        );
        go(&mut tree, Nav::Left); // collapses the table again
        assert_eq!(sel(&tree), Some(tkey()));
        go(&mut tree, Nav::Left); // goes to the schema
        assert_eq!(sel(&tree), Some(skey()));
        go(&mut tree, Nav::Bottom);
        assert_eq!(tree.selected_index(&cache), 3);
        go(&mut tree, Nav::Top);
        assert_eq!(sel(&tree), Some(ckey()));
        go(&mut tree, Nav::Row(3));
        assert_eq!(sel(&tree), Some(tkey()));
        go(&mut tree, Nav::PageUp);
        assert_eq!(sel(&tree), Some(ckey()));
        go(&mut tree, Nav::Down);
        go(&mut tree, Nav::Left); // the schema: collapse it
        assert_eq!(tree.rows(&cache).len(), 2);
        go(&mut tree, Nav::Left); // to the connection
        go(&mut tree, Nav::Left); // collapse it
        assert_eq!(tree.rows(&cache).len(), 1);
        go(&mut tree, Nav::Left); // a root without parent stays
        assert_eq!(sel(&tree), Some(ckey()));
    }

    #[test]
    fn panel_renders_title_and_rows() {
        i18n::init(Locale::PtBr);
        let mut tree = DbTree::default();
        tree.set_connections(&[conn()]);
        let cache = MetadataCache::default();
        let theme = Theme::default();
        let area = Rect::new(0, 0, 30, 5);
        let mut buf = Buffer::empty(area);
        DbTreePanel {
            state: &tree,
            cache: &cache,
            focused: true,
            theme: &theme,
            set: IconSet::None,
            hits: None,
        }
        .render(area, &mut buf);
        let text: String = (0..5)
            .map(|y| (0..30).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains(tr(Msg::DbTreeTitle)), "{text}");
        assert!(text.contains("Local"), "{text}");
    }

    #[test]
    fn error_is_attributed_to_the_failing_request_only() {
        let mut tree = DbTree::default();
        let mut cache = MetadataCache::default();
        tree.set_connections(&[conn()]);
        cache.apply(
            &mk(),
            0,
            MetadataResponse::Schemas(vec![SchemaInfo {
                name: "main".into(),
            }]),
        );
        tree.toggle(&ckey(), &cache);
        tree.toggle(&skey(), &cache); // Tables{main} loading
        cache.apply(
            &mk(),
            0,
            MetadataResponse::Tables {
                schema: "main".into(),
                tables: vec![info("orders", TableType::Table)],
            },
        );
        // Table request goes out while the Tables answer is still in flight.
        tree.loading.insert(tkey());
        tree.expanded.insert(tkey());
        tree.on_metadata(
            &mk(),
            &MetadataRequest::Table {
                schema: "main".into(),
                table: "orders".into(),
            },
            &Err(DbError::Connect("boom".into())),
        );
        let rows = tree.rows(&cache);
        let main = rows.iter().find(|r| r.key == Some(skey())).unwrap();
        let orders = rows.iter().find(|r| r.key == Some(tkey())).unwrap();
        assert!(main.expanded && main.loading && main.error.is_none());
        assert!(!orders.expanded && !orders.loading && orders.error.is_some());
        // The other load completes normally.
        let resp = MetadataResponse::Tables {
            schema: "main".into(),
            tables: vec![],
        };
        tree.on_metadata(
            &mk(),
            &MetadataRequest::Tables {
                schema: "main".into(),
            },
            &Ok(resp),
        );
        let main = tree
            .rows(&cache)
            .into_iter()
            .find(|r| r.key == Some(skey()))
            .unwrap();
        assert!(main.expanded && !main.loading && main.error.is_none());
    }

    #[test]
    fn selection_follows_node_when_rows_are_inserted_above() {
        let mut a = conn();
        a.id = "a".into();
        a.name = "A".into();
        let mut b = conn();
        b.id = "b".into();
        b.name = "B".into();
        let mut tree = DbTree::default();
        let mut cache = MetadataCache::default();
        tree.set_connections(&[a, b]);
        let a_key = NodeKey::Conn("a".into());
        let b_key = NodeKey::Conn("b".into());
        assert!(tree.toggle(&a_key, &cache).is_some());
        tree.move_selection(1, &cache);
        assert_eq!(
            tree.rows(&cache)[tree.selected_index(&cache)].key,
            Some(b_key.clone())
        );
        // A's schemas arrive and insert a row above B.
        let resp = MetadataResponse::Schemas(vec![SchemaInfo {
            name: "main".into(),
        }]);
        cache.apply(&MetaKey::new("a", None), 0, resp.clone());
        tree.on_metadata(
            &MetaKey::new("a", None),
            &MetadataRequest::Schemas,
            &Ok(resp),
        );
        assert_eq!(tree.rows(&cache).len(), 3);
        assert_eq!(
            tree.rows(&cache)[tree.selected_index(&cache)].key,
            Some(b_key)
        );
        // Removing the selected connection falls back to a valid index.
        tree.set_connections(&[conn_with_id("a")]);
        assert!(tree.selected_index(&cache) < tree.rows(&cache).len());
    }

    fn conn_with_id(id: &str) -> ConnectionConfig {
        let mut c = conn();
        c.id = id.into();
        c
    }

    #[test]
    fn filter_loaded_nodes() {
        use crossterm::event::{KeyCode, KeyModifiers};
        let mut tree = DbTree::default();
        let mut cache = MetadataCache::default();
        tree.set_connections(&[conn()]);
        cache.apply(
            &mk(),
            0,
            MetadataResponse::Schemas(vec![SchemaInfo {
                name: "main".into(),
            }]),
        );
        cache.apply(
            &mk(),
            0,
            MetadataResponse::Tables {
                schema: "main".into(),
                tables: vec![
                    info("orders", TableType::Table),
                    info("customers", TableType::Table),
                ],
            },
        );
        tree.expanded.insert(ckey());
        tree.expanded.insert(skey());
        tree.begin_filter();
        assert!(tree.filtering());
        for c in "ORD".chars() {
            let k = KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
            assert!(tree.filter_key(&k, &cache));
        }
        assert_eq!(labels(&tree, &cache), ["Local", "main", "orders"]);
        assert_eq!(tree.selected_index(&cache), 2);
        // Collapsing under a filter re-applies it (the match is hidden).
        tree.expanded.remove(&skey());
        assert!(labels(&tree, &cache).is_empty());
        tree.expanded.insert(skey());
        let esc = KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE);
        assert!(tree.filter_key(&esc, &cache));
        assert!(tree.filter.is_none());
        assert_eq!(labels(&tree, &cache).len(), 4);
        assert_eq!(tree.selected_index(&cache), 2);
    }

    fn pg_conn() -> ConnectionConfig {
        ConnectionConfig {
            id: "pg".into(),
            name: "PG".into(),
            group: None,
            kind: DriverKind::Postgres,
            production: false,
            transactions: TxDefault::Default,
            ai_notice_accepted: false,
            ai_notice_accepted_for: Vec::new(),
            params: ConnectionParams::Network {
                host: "db".into(),
                port: 5432,
                user: "me".into(),
                database: Some("app".into()),
                password: Default::default(),
                tls: Default::default(),
                tls_ca: None,
                ssh: None,
                docker: None,
                mongo: None,
            },
        }
    }

    #[test]
    fn postgres_shows_database_level() {
        i18n::init(Locale::PtBr);
        let mut tree = DbTree::default();
        let mut cache = MetadataCache::default();
        tree.set_connections(&[pg_conn()]);
        let pg = NodeKey::Conn("pg".into());
        let app = MetaKey::new("pg", Some("app"));
        let other = MetaKey::new("pg", Some("other"));
        // Expanding the connection asks the default database's worker for
        // the list of databases.
        assert_eq!(
            tree.toggle(&pg, &cache),
            Some((app.clone(), MetadataRequest::Databases))
        );
        let dbs = MetadataResponse::Databases(vec!["other".into(), "app".into()]);
        cache.apply(&app, 0, dbs.clone());
        tree.on_metadata(&app, &MetadataRequest::Databases, &Ok(dbs));
        // The default database comes first, marked.
        assert_eq!(labels(&tree, &cache), ["PG", "app *", "other"]);
        let rows = tree.rows(&cache);
        assert!(!rows[0].loading);
        assert_eq!(rows[1].depth, 1);
        let other_node = NodeKey::Database {
            conn: "pg".into(),
            database: "other".into(),
        };
        assert_eq!(rows[2].key, Some(other_node.clone()));
        // Expanding a database asks that database's worker for schemas.
        tree.move_selection(2, &cache);
        assert_eq!(
            tree.toggle_selected(&cache),
            DbTreeAction::Request {
                key: other.clone(),
                request: MetadataRequest::Schemas
            }
        );
        assert!(tree.rows(&cache)[2].loading);
        let schemas = MetadataResponse::Schemas(vec![SchemaInfo {
            name: "public".into(),
        }]);
        cache.apply(&other, 0, schemas.clone());
        tree.on_metadata(&other, &MetadataRequest::Schemas, &Ok(schemas));
        assert_eq!(labels(&tree, &cache), ["PG", "app *", "other", "public"]);
        let public = NodeKey::Schema {
            conn: "pg".into(),
            database: Some("other".into()),
            schema: "public".into(),
        };
        assert_eq!(tree.rows(&cache)[3].key, Some(public.clone()));
        assert_eq!(tree.rows(&cache)[3].depth, 2);
        assert_eq!(
            tree.toggle(&public, &cache),
            Some((
                other.clone(),
                MetadataRequest::Tables {
                    schema: "public".into()
                }
            ))
        );
        // The same schema in the default database is another node.
        cache.apply(
            &app,
            0,
            MetadataResponse::Schemas(vec![SchemaInfo {
                name: "public".into(),
            }]),
        );
        let app_node = NodeKey::Database {
            conn: "pg".into(),
            database: "app".into(),
        };
        assert_eq!(tree.toggle(&app_node, &cache), None);
        assert_eq!(
            labels(&tree, &cache),
            ["PG", "app *", "public", "other", "public"]
        );
        // The selection follows the row, and reload targets its database.
        assert_eq!(tree.selected_meta_key(&cache), Some(other.clone()));
        let sel = tree.selection(&cache);
        assert_eq!(sel.meta, Some(other.clone()));
        assert_eq!(sel.rows, 5);
        assert_eq!(sel.key, tree.rows(&cache)[tree.selected_index(&cache)].key);
        tree.move_selection(-10, &cache);
        assert_eq!(
            tree.selected_meta_key(&cache),
            Some(MetaKey::new("pg", None))
        );
        assert_eq!(tree.selection(&cache).key, Some(NodeKey::Conn("pg".into())));
        // A failed worker marks its database, not the connection.
        tree.set_meta_error(&other, "boom".into());
        let rows = tree.rows(&cache);
        let o = rows
            .iter()
            .find(|r| r.key == Some(other_node.clone()))
            .unwrap();
        assert_eq!(o.error.as_deref(), Some("boom"));
        assert!(!o.expanded);
        assert!(rows[0].error.is_none());
        // The filter keeps the database of a match.
        tree.begin_filter();
        for c in "pub".chars() {
            let k = KeyEvent::new(
                crossterm::event::KeyCode::Char(c),
                crossterm::event::KeyModifiers::NONE,
            );
            tree.filter_key(&k, &cache);
        }
        assert_eq!(labels(&tree, &cache), ["PG", "app *", "public"]);
    }

    #[test]
    fn postgres_database_reset_keeps_the_others() {
        let mut tree = DbTree::default();
        let mut cache = MetadataCache::default();
        tree.set_connections(&[pg_conn()]);
        let app = MetaKey::new("pg", Some("app"));
        let other = MetaKey::new("pg", Some("other"));
        cache.apply(
            &app,
            0,
            MetadataResponse::Databases(vec!["app".into(), "other".into()]),
        );
        let public = MetadataResponse::Schemas(vec![SchemaInfo {
            name: "public".into(),
        }]);
        cache.apply(&app, 0, public.clone());
        cache.apply(&other, 0, public);
        tree.toggle(&NodeKey::Conn("pg".into()), &cache);
        for db in ["app", "other"] {
            tree.toggle(
                &NodeKey::Database {
                    conn: "pg".into(),
                    database: db.into(),
                },
                &cache,
            );
        }
        assert_eq!(labels(&tree, &cache).len(), 5);
        tree.reset_database("pg", "other");
        assert_eq!(labels(&tree, &cache), ["PG", "app *", "public", "other"]);
        // A connection-level failure of the default worker while the
        // databases load goes on the connection.
        tree.reset_conn("pg");
        cache.clear_conn("pg");
        assert!(tree.toggle(&NodeKey::Conn("pg".into()), &cache).is_some());
        tree.set_meta_error(&app, "down".into());
        let rows = tree.rows(&cache);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].error.as_deref(), Some("down"));
        assert!(!rows[0].loading && !rows[0].expanded);
    }

    #[test]
    fn sqlite_tree_unchanged() {
        i18n::init(Locale::PtBr);
        let mut tree = DbTree::default();
        let mut cache = MetadataCache::default();
        let mut prod = conn_with_id("c2");
        prod.name = "Prod".into();
        prod.production = true;
        tree.set_connections(&[conn(), prod]);
        cache.apply(
            &mk(),
            0,
            MetadataResponse::Schemas(vec![SchemaInfo {
                name: "main".into(),
            }]),
        );
        cache.apply(
            &mk(),
            0,
            MetadataResponse::Tables {
                schema: "main".into(),
                tables: vec![info("orders", TableType::Table), info("v", TableType::View)],
            },
        );
        cache.apply(&mk(), 0, MetadataResponse::Table(orders()));
        for k in [
            ckey(),
            skey(),
            tkey(),
            fkey(FolderKind::Columns),
            fkey(FolderKind::Keys),
            fkey(FolderKind::Indexes),
        ] {
            assert_eq!(tree.toggle(&k, &cache), None);
        }
        assert_eq!(
            tree.toggle(&NodeKey::Conn("c2".into()), &cache),
            Some((MetaKey::new("c2", None), MetadataRequest::Schemas))
        );
        let theme = Theme::default();
        let area = Rect::new(0, 0, 44, 18);
        let mut buf = Buffer::empty(area);
        DbTreePanel {
            state: &tree,
            cache: &cache,
            focused: true,
            theme: &theme,
            set: IconSet::None,
            hits: None,
        }
        .render(area, &mut buf);
        let text: Vec<String> = (0..18)
            .map(|y| (0..44).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect();
        // The rendering of a SQLite tree before the database level existed.
        let want = [
            "╭ Bancos ──────────────────────────────────╮",
            "│▾ Local                                   │",
            "│  ▾ main                                  │",
            "│    ▾ orders                              │",
            "│      ▾ colunas                           │",
            "│          🔑  id  INTEGER                  │",
            "│          customer_id  INTEGER            │",
            "│      ▾ chaves                            │",
            "│          🔑  PK (id)                      │",
            "│          FK customer_id → customers.id   │",
            "│      ▾ índices                           │",
            "│          idx_orders_customer (customer_id│",
            "│    ▸ v (view)                            │",
            "│▾ ● Prod carregando…                      │",
            "│                                          │",
            "│                                          │",
            "│                                          │",
            "╰──────────────────────────────────────────╯",
        ];
        assert_eq!(text, want);
        let depths: Vec<usize> = tree.rows(&cache).iter().map(|r| r.depth).collect();
        assert_eq!(depths, [0, 1, 2, 3, 4, 4, 3, 4, 4, 3, 4, 2, 0]);
    }

    // ---- Icons (spec §9.2) ----

    /// The tree drawn in `set`: its buffer and hit map.
    fn draw_set(
        tree: &DbTree,
        cache: &MetadataCache,
        set: IconSet,
        w: u16,
        h: u16,
    ) -> (Buffer, HitMap) {
        let theme = Theme::default();
        let area = Rect::new(0, 0, w, h);
        let mut buf = Buffer::empty(area);
        let mut hits = HitMap::default();
        DbTreePanel {
            state: tree,
            cache,
            focused: false,
            theme: &theme,
            set,
            hits: Some(&mut hits),
        }
        .render(area, &mut buf);
        (buf, hits)
    }

    fn row_text(buf: &Buffer, y: u16) -> String {
        (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect()
    }

    /// A Postgres connection opened down to `app`'s `public` schema, which
    /// has `orders`; a production SQLite connection, closed.
    fn icon_tree() -> (DbTree, MetadataCache) {
        let mut tree = DbTree::default();
        let mut cache = MetadataCache::default();
        let mut prod = conn_with_id("c2");
        prod.name = "Prod".into();
        prod.production = true;
        tree.set_connections(&[pg_conn(), prod]);
        let app = MetaKey::new("pg", Some("app"));
        cache.apply(
            &app,
            0,
            MetadataResponse::Databases(vec!["app".into(), "other".into()]),
        );
        cache.apply(
            &app,
            0,
            MetadataResponse::Schemas(vec![SchemaInfo {
                name: "public".into(),
            }]),
        );
        let mut orders = info("orders", TableType::Table);
        orders.schema = "public".into();
        cache.apply(
            &app,
            0,
            MetadataResponse::Tables {
                schema: "public".into(),
                tables: vec![orders],
            },
        );
        tree.toggle(&NodeKey::Conn("pg".into()), &cache);
        tree.toggle(
            &NodeKey::Database {
                conn: "pg".into(),
                database: "app".into(),
            },
            &cache,
        );
        tree.toggle(&public_key(), &cache);
        (tree, cache)
    }

    fn public_key() -> NodeKey {
        NodeKey::Schema {
            conn: "pg".into(),
            database: Some("app".into()),
            schema: "public".into(),
        }
    }

    #[test]
    fn tree_icons_per_kind() {
        i18n::init(Locale::PtBr);
        let (mut tree, cache) = icon_tree();
        assert_eq!(
            labels(&tree, &cache),
            ["PG", "app *", "public", "orders", "other", "Prod"]
        );
        let (buf, _) = draw_set(&tree, &cache, IconSet::Emoji, 40, 8);
        let row = |y| row_text(&buf, y);
        assert!(row(1).starts_with("│▾ 🐘  PG "), "{}", row(1));
        assert!(row(2).starts_with("│  ▾ 🛢"), "{}", row(2));
        assert!(row(2).contains(" app *"), "{}", row(2));
        assert!(row(3).starts_with("│    ▾ 📂  public "), "{}", row(3));
        // Tables have no icon.
        assert!(row(4).starts_with("│      ▸ orders "), "{}", row(4));
        assert!(row(5).starts_with("│  ▸ 🛢"), "{}", row(5));
        // Production: the red dot, then the engine.
        assert!(row(6).starts_with("│▸ ● 🪶  Prod "), "{}", row(6));
        assert_eq!(buf[(3, 6)].fg, Theme::default().production);
        // A closed schema has the closed folder.
        tree.toggle(&public_key(), &cache);
        let (buf, _) = draw_set(&tree, &cache, IconSet::Emoji, 40, 8);
        assert!(
            row_text(&buf, 3).starts_with("│    ▸ 📁  public "),
            "{}",
            row_text(&buf, 3)
        );
    }

    #[test]
    fn tree_marks_docker_connections() {
        i18n::init(Locale::PtBr);
        let (mut tree, cache) = icon_tree();
        let mut pg = pg_conn();
        if let ConnectionParams::Network { docker, .. } = &mut pg.params {
            *docker = Some(crate::config::connections::DockerLink {
                target: crate::config::connections::DockerTarget::Container {
                    container: "pg".into(),
                },
                container_port: None,
            });
        }
        let mut prod = conn_with_id("c2");
        prod.name = "Prod".into();
        prod.production = true;
        tree.set_connections(&[pg, prod]);
        assert!(tree.docker_of("pg"));
        assert!(!tree.docker_of("c2"));
        let (buf, _) = draw_set(&tree, &cache, IconSet::Emoji, 40, 8);
        assert!(row_text(&buf, 1).contains("PG 🐳"), "{}", row_text(&buf, 1));
        assert!(!row_text(&buf, 6).contains('🐳'), "{}", row_text(&buf, 6));
        let (buf, _) = draw_set(&tree, &cache, IconSet::None, 40, 8);
        assert!(!row_text(&buf, 1).contains('🐳'), "{}", row_text(&buf, 1));
    }

    #[test]
    fn nerd_icons_take_their_colors() {
        i18n::init(Locale::PtBr);
        let (tree, cache) = icon_tree();
        let (buf, _) = draw_set(&tree, &cache, IconSet::Nerd, 40, 8);
        // The engine's logo in its brand color, the folder in yellow.
        assert_eq!(buf[(3, 1)].symbol(), "\u{e76e}");
        assert_eq!(
            Some(buf[(3, 1)].fg),
            crate::ui::theme::engine_color(DriverKind::Postgres)
        );
        assert_eq!(buf[(7, 3)].symbol(), "\u{f07c}");
        assert_eq!(buf[(7, 3)].fg, crate::ui::theme::folder_color());
        assert_eq!(buf[(5, 2)].symbol(), "\u{f01bc}");
    }

    #[test]
    fn none_set_tree_is_unchanged() {
        i18n::init(Locale::PtBr);
        let (tree, cache) = icon_tree();
        let (buf, _) = draw_set(&tree, &cache, IconSet::None, 40, 8);
        assert!(row_text(&buf, 1).starts_with("│▾ PG "));
        assert!(row_text(&buf, 3).starts_with("│    ▾ public "));
        assert!(row_text(&buf, 6).starts_with("│▸ ● Prod "));
    }

    #[test]
    fn icons_leave_the_targets_where_they_were() {
        i18n::init(Locale::PtBr);
        let (tree, cache) = icon_tree();
        let (_, none) = draw_set(&tree, &cache, IconSet::None, 40, 8);
        let (_, emoji) = draw_set(&tree, &cache, IconSet::Emoji, 40, 8);
        for i in 0..6 {
            for target in [
                Target::TreeRow(Focus::Databases, i),
                Target::TreeMarker(Focus::Databases, i),
            ] {
                assert_eq!(none.rect_of(target), emoji.rect_of(target), "{target:?}");
            }
        }
    }

    // ---- Groups ----

    fn gconn(id: &str, group: Option<&str>) -> ConnectionConfig {
        let mut c = conn_with_id(id);
        c.name = id.into();
        c.group = group.map(str::to_owned);
        c
    }

    /// Connections `b` (Vebi), `c` (loose) and `a` (gestcom), in this file
    /// order.
    fn group_tree() -> (DbTree, MetadataCache) {
        let mut tree = DbTree::default();
        tree.set_connections(&[
            gconn("b", Some("Vebi")),
            gconn("c", None),
            gconn("a", Some("gestcom")),
        ]);
        (tree, MetadataCache::default())
    }

    fn gkey(k: &str) -> NodeKey {
        NodeKey::Group(k.into())
    }

    fn depths(tree: &DbTree, cache: &MetadataCache) -> Vec<usize> {
        tree.rows(cache).iter().map(|r| r.depth).collect()
    }

    fn select_label(tree: &mut DbTree, cache: &MetadataCache, label: &str) {
        let i = labels(tree, cache).iter().position(|l| l == label).unwrap();
        let cur = tree.selected_index(cache) as isize;
        tree.move_selection(i as isize - cur, cache);
    }

    #[test]
    fn groups_come_first_then_loose() {
        let (tree, cache) = group_tree();
        assert_eq!(labels(&tree, &cache), ["gestcom", "Vebi", "c"]);
        assert_eq!(depths(&tree, &cache), [0, 0, 0]);
        let rows = tree.rows(&cache);
        assert!(rows[0].expandable && !rows[0].expanded);
        assert_eq!(rows[0].key, Some(gkey("gestcom")));
    }

    #[test]
    fn expanding_a_group_shows_its_connections() {
        let (mut tree, cache) = group_tree();
        assert_eq!(tree.toggle(&gkey("vebi"), &cache), None);
        assert_eq!(labels(&tree, &cache), ["gestcom", "Vebi", "b", "c"]);
        assert_eq!(depths(&tree, &cache), [0, 0, 1, 0]);
        assert_eq!(tree.toggle(&gkey("vebi"), &cache), None);
        assert_eq!(labels(&tree, &cache), ["gestcom", "Vebi", "c"]);
    }

    #[test]
    fn connection_in_group_children_shift() {
        let mut tree = DbTree::default();
        let mut cache = MetadataCache::default();
        let mut c = conn();
        c.group = Some("Vebi".into());
        tree.set_connections(&[c]);
        tree.toggle(&gkey("vebi"), &cache);
        tree.toggle(&ckey(), &cache);
        feed(
            &mut tree,
            &mut cache,
            MetadataResponse::Schemas(vec![SchemaInfo {
                name: "main".into(),
            }]),
        );
        assert_eq!(labels(&tree, &cache), ["Vebi", "Local", "main"]);
        assert_eq!(depths(&tree, &cache), [0, 1, 2]);
    }

    #[test]
    fn mixed_case_is_one_folder() {
        let mut tree = DbTree::default();
        tree.set_connections(&[gconn("x", Some("Vebi")), gconn("y", Some("vebi"))]);
        let cache = MetadataCache::default();
        assert_eq!(labels(&tree, &cache), ["Vebi"]);
        tree.toggle(&gkey("vebi"), &cache);
        assert_eq!(labels(&tree, &cache), ["Vebi", "x", "y"]);
    }

    #[test]
    fn group_row_has_no_connection() {
        let (mut tree, cache) = group_tree();
        tree.toggle(&gkey("vebi"), &cache);
        select_label(&mut tree, &cache, "Vebi");
        assert_eq!(tree.selected_conn(&cache), None);
        assert_eq!(tree.selected_meta_key(&cache), None);
        assert_eq!(tree.selection(&cache).meta, None);
        assert_eq!(tree.selected_group(&cache).as_deref(), Some("Vebi"));
        select_label(&mut tree, &cache, "b");
        assert_eq!(tree.selected_conn(&cache).as_deref(), Some("b"));
        assert_eq!(tree.selected_group(&cache).as_deref(), Some("Vebi"));
        select_label(&mut tree, &cache, "c");
        assert_eq!(tree.selected_group(&cache), None);
    }

    #[test]
    fn filter_finds_connections_in_collapsed_groups() {
        use crossterm::event::{KeyCode, KeyModifiers};
        let (mut tree, cache) = group_tree();
        tree.begin_filter();
        tree.filter_key(
            &KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE),
            &cache,
        );
        assert_eq!(labels(&tree, &cache), ["gestcom", "a"]);
        assert_eq!(tree.selected_conn(&cache).as_deref(), Some("a"));
        tree.clear_filter();
        assert_eq!(labels(&tree, &cache), ["gestcom", "a", "Vebi", "c"]);
        assert_eq!(tree.selected_conn(&cache).as_deref(), Some("a"));
    }

    #[test]
    fn filter_matching_a_group_keeps_its_connections() {
        use crossterm::event::{KeyCode, KeyModifiers};
        let (mut tree, cache) = group_tree();
        tree.begin_filter();
        for ch in "veb".chars() {
            tree.filter_key(
                &KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
                &cache,
            );
        }
        assert_eq!(labels(&tree, &cache), ["Vebi", "b"]);
    }

    #[test]
    fn expand_group_of_opens_the_folder() {
        let (mut tree, cache) = group_tree();
        tree.expand_group_of("a");
        assert_eq!(labels(&tree, &cache), ["gestcom", "a", "Vebi", "c"]);
        tree.expand_group_of("c");
        assert_eq!(labels(&tree, &cache), ["gestcom", "a", "Vebi", "c"]);
    }

    #[test]
    fn no_groups_no_folders() {
        let mut tree = DbTree::default();
        tree.set_connections(&[gconn("x", None), gconn("y", None)]);
        assert_eq!(labels(&tree, &MetadataCache::default()), ["x", "y"]);
    }

    #[test]
    fn groups_drawn_as_folders() {
        i18n::init(Locale::PtBr);
        let (mut tree, cache) = group_tree();
        tree.toggle(&gkey("vebi"), &cache);
        let (buf, _) = draw_set(&tree, &cache, IconSet::Emoji, 30, 6);
        let text: Vec<String> = (0..6).map(|y| row_text(&buf, y)).collect();
        insta::assert_snapshot!(text.join("\n"));
    }

    fn mongo_conn() -> ConnectionConfig {
        ConnectionConfig {
            id: "m1".into(),
            name: "Mongo".into(),
            group: None,
            kind: DriverKind::Mongodb,
            production: false,
            transactions: TxDefault::Default,
            ai_notice_accepted: false,
            ai_notice_accepted_for: Vec::new(),
            params: ConnectionParams::Network {
                host: "db".into(),
                port: 27017,
                user: String::new(),
                database: None,
                password: Default::default(),
                tls: Default::default(),
                tls_ca: None,
                ssh: None,
                docker: None,
                mongo: None,
            },
        }
    }

    #[test]
    fn mongo_tables_have_fields_and_indexes() {
        i18n::init(Locale::PtBr);
        let key = MetaKey::new("m1", None);
        let mut tree = DbTree::default();
        let mut cache = MetadataCache::default();
        tree.set_connections(&[mongo_conn()]);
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
                tables: vec![info("orders", TableType::Table)],
            },
        );
        let field = |name: &str, ty: &str, pk: bool| ColumnInfo {
            name: name.into(),
            type_name: ty.into(),
            nullable: !pk,
            primary_key: pk,
            generated: false,
        };
        let index = |name: &str, cols: &[&str], unique, ttl_seconds, partial| IndexInfo {
            name: name.into(),
            columns: cols.iter().map(|c| c.to_string()).collect(),
            unique,
            ttl_seconds,
            partial,
        };
        cache.apply(
            &key,
            0,
            MetadataResponse::Table(TableDetail {
                table: info("orders", TableType::Table),
                columns: vec![
                    field("_id", "objectId", true),
                    field("end.cidade", "string|null", false),
                ],
                indexes: vec![
                    index("_id_", &["_id"], true, None, false),
                    index("ttl", &["criado -1"], false, Some(3600), false),
                    index("st", &["status", "total -1"], false, None, true),
                ],
                foreign_keys: vec![],
            }),
        );
        let node = |folder: Option<FolderKind>| {
            let (conn, database, schema, table) = (
                "m1".to_string(),
                None,
                "main".to_string(),
                "orders".to_string(),
            );
            match folder {
                None => NodeKey::Table {
                    conn,
                    database,
                    schema,
                    table,
                },
                Some(folder) => NodeKey::Folder {
                    conn,
                    database,
                    schema,
                    table,
                    folder,
                },
            }
        };
        let schema = NodeKey::Schema {
            conn: "m1".into(),
            database: None,
            schema: "main".into(),
        };
        for k in [
            NodeKey::Conn("m1".into()),
            schema,
            node(None),
            node(Some(FolderKind::Columns)),
            node(Some(FolderKind::Indexes)),
        ] {
            assert_eq!(tree.toggle(&k, &cache), None);
        }
        let rows = tree.rows(&cache);
        let below: Vec<(&str, &str)> = rows
            .iter()
            .skip_while(|r| r.label != "orders")
            .skip(1)
            .map(|r| (r.label.as_str(), r.icon))
            .collect();
        assert_eq!(
            below,
            [
                ("campos", ""),
                ("_id  objectId", "🔑"),
                ("end.cidade  string|null", ""),
                ("índices", ""),
                ("_id_ (_id) único", ""),
                ("ttl (criado -1) TTL 3600s", ""),
                ("st (status, total -1) parcial", ""),
            ]
        );
    }
}
