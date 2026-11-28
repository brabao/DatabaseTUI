//! Databases panel: a lazily loaded tree of connections, schemas, tables and
//! their columns, keys and indexes.
//!
//! The tree never talks to a database. Expanding a node without cached data
//! returns the [`MetadataRequest`] the app must send to that connection's
//! metadata worker; the answer comes back through [`DbTree::on_metadata`].
//!
//! The optional database level (PostgreSQL and friends) is left for M4: in M1
//! SQLite goes connection -> schema directly.

use std::collections::{HashMap, HashSet};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Widget};

use crate::config::connections::ConnectionConfig;
use crate::db::worker::{MetadataRequest, MetadataResponse};
use crate::db::DbError;
use crate::i18n::{tr, Msg};
use crate::metadata::MetadataCache;
use crate::ui::theme::Theme;

/// A table sub-folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FolderKind {
    /// The table's columns.
    Columns,
    /// Primary and foreign keys.
    Keys,
    /// Indexes.
    Indexes,
}

/// Identity of an expandable tree node.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum NodeKey {
    /// A saved connection.
    Conn(String),
    /// A schema of a connection.
    Schema {
        /// Connection id.
        conn: String,
        /// Schema name.
        schema: String,
    },
    /// A table or view.
    Table {
        /// Connection id.
        conn: String,
        /// Schema name.
        schema: String,
        /// Table name.
        table: String,
    },
    /// A folder under a table.
    Folder {
        /// Connection id.
        conn: String,
        /// Schema name.
        schema: String,
        /// Table name.
        table: String,
        /// Which folder.
        folder: FolderKind,
    },
}

impl NodeKey {
    fn conn(&self) -> &str {
        match self {
            NodeKey::Conn(c)
            | NodeKey::Schema { conn: c, .. }
            | NodeKey::Table { conn: c, .. }
            | NodeKey::Folder { conn: c, .. } => c,
        }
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
    /// Send this request to the connection's metadata worker.
    Request {
        /// Connection id.
        conn: String,
        /// Request to send.
        request: MetadataRequest,
    },
    /// Open the new-connection form.
    NewConnection,
    /// Edit this connection.
    Edit(String),
    /// Confirm and delete this connection.
    Delete(String),
    /// Drop cached metadata of this connection and reload it.
    Reload(String),
}

struct TreeLine {
    row: TreeRow,
    conn: String,
}

/// Expansion, loading and selection state of the Databases tree.
#[derive(Debug, Default)]
pub struct DbTree {
    connections: Vec<ConnectionConfig>,
    expanded: HashSet<NodeKey>,
    loading: HashSet<NodeKey>,
    errors: HashMap<NodeKey, String>,
    /// Index of the selected row.
    pub selected: usize,
}

impl DbTree {
    /// Replaces the connection list, forgetting state of removed connections.
    pub fn set_connections(&mut self, conns: &[ConnectionConfig]) {
        self.connections = conns.to_vec();
        let live: HashSet<&str> = self.connections.iter().map(|c| c.id.as_str()).collect();
        self.expanded.retain(|k| live.contains(k.conn()));
        self.loading.retain(|k| live.contains(k.conn()));
        self.errors.retain(|k, _| live.contains(k.conn()));
    }

    /// Forgets expansion, loading and errors of a connection (used on reload).
    pub fn reset_conn(&mut self, conn: &str) {
        self.expanded.retain(|k| k.conn() != conn);
        self.loading.retain(|k| k.conn() != conn);
        self.errors.retain(|k, _| k.conn() != conn);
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

    fn lines(&self, cache: &MetadataCache) -> Vec<TreeLine> {
        let mut out = Vec::new();
        for c in &self.connections {
            let id = c.id.as_str();
            let push = |out: &mut Vec<TreeLine>, row: TreeRow| {
                out.push(TreeLine {
                    row,
                    conn: id.to_string(),
                })
            };
            let ckey = NodeKey::Conn(c.id.clone());
            let icon = if c.production { "●" } else { "" };
            let open = self.expanded.contains(&ckey);
            push(&mut out, self.node(ckey, 0, c.name.clone(), icon));
            let Some(schemas) = cache.schemas(id).filter(|_| open) else {
                continue;
            };
            for s in schemas {
                let skey = NodeKey::Schema {
                    conn: c.id.clone(),
                    schema: s.name.clone(),
                };
                let open = self.expanded.contains(&skey);
                push(&mut out, self.node(skey, 1, s.name.clone(), ""));
                let Some(tables) = cache.tables(id, &s.name).filter(|_| open) else {
                    continue;
                };
                for t in tables {
                    let tkey = NodeKey::Table {
                        conn: c.id.clone(),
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
                    push(&mut out, self.node(tkey, 2, label, ""));
                    let Some(detail) = cache.table(id, &s.name, &t.name).filter(|_| open) else {
                        continue;
                    };
                    for folder in [FolderKind::Columns, FolderKind::Keys, FolderKind::Indexes] {
                        let fkey = NodeKey::Folder {
                            conn: c.id.clone(),
                            schema: s.name.clone(),
                            table: t.name.clone(),
                            folder,
                        };
                        let open = self.expanded.contains(&fkey);
                        let name = match folder {
                            FolderKind::Columns => tr(Msg::FolderColumns),
                            FolderKind::Keys => tr(Msg::FolderKeys),
                            FolderKind::Indexes => tr(Msg::FolderIndexes),
                        };
                        push(&mut out, self.node(fkey, 3, name.to_string(), ""));
                        if !open {
                            continue;
                        }
                        for (label, icon) in folder_leaves(folder, detail) {
                            push(&mut out, Self::leaf(4, label, icon));
                        }
                    }
                }
            }
        }
        out
    }

    /// Expands or collapses a node. Expanding a node whose data is not in
    /// `cache` returns the connection id and the request to send, and marks
    /// the node as loading.
    pub fn toggle(
        &mut self,
        key: &NodeKey,
        cache: &MetadataCache,
    ) -> Option<(String, MetadataRequest)> {
        if self.expanded.remove(key) {
            return None;
        }
        self.expanded.insert(key.clone());
        let request = match key {
            NodeKey::Conn(c) => cache
                .schemas(c)
                .is_none()
                .then_some(MetadataRequest::Schemas),
            NodeKey::Schema { conn, schema } => {
                cache
                    .tables(conn, schema)
                    .is_none()
                    .then(|| MetadataRequest::Tables {
                        schema: schema.clone(),
                    })
            }
            NodeKey::Table {
                conn,
                schema,
                table,
            } => cache
                .table(conn, schema, table)
                .is_none()
                .then(|| MetadataRequest::Table {
                    schema: schema.clone(),
                    table: table.clone(),
                }),
            NodeKey::Folder { .. } => None,
        }?;
        if !self.loading.insert(key.clone()) {
            return None; // already requested
        }
        self.errors.remove(key);
        Some((key.conn().to_string(), request))
    }

    /// Records the outcome of a metadata request for `conn`.
    ///
    /// Success clears the matching node's loading flag (the data itself lives
    /// in the [`MetadataCache`]). A failure carries no node, so it is attached
    /// to every node of the connection that was loading, which are collapsed
    /// again so that expanding retries.
    pub fn on_metadata(&mut self, conn: &str, result: &Result<MetadataResponse, DbError>) {
        match result {
            Ok(resp) => {
                let key = match resp {
                    MetadataResponse::Schemas(_) => Some(NodeKey::Conn(conn.to_string())),
                    MetadataResponse::Tables { schema, .. } => Some(NodeKey::Schema {
                        conn: conn.to_string(),
                        schema: schema.clone(),
                    }),
                    MetadataResponse::Table(d) => Some(NodeKey::Table {
                        conn: conn.to_string(),
                        schema: d.table.schema.clone(),
                        table: d.table.name.clone(),
                    }),
                    MetadataResponse::Databases(_) | MetadataResponse::ForeignKeys { .. } => None,
                };
                if let Some(k) = key {
                    self.loading.remove(&k);
                    self.errors.remove(&k);
                }
            }
            Err(e) => {
                let failed: Vec<NodeKey> = self
                    .loading
                    .iter()
                    .filter(|k| k.conn() == conn)
                    .cloned()
                    .collect();
                for k in failed {
                    self.loading.remove(&k);
                    self.expanded.remove(&k);
                    self.errors.insert(k, e.to_string());
                }
            }
        }
    }

    /// Marks a connection as failed (e.g. it could not be opened).
    pub fn set_conn_error(&mut self, conn: &str, message: String) {
        let key = NodeKey::Conn(conn.to_string());
        self.loading.remove(&key);
        self.expanded.remove(&key);
        self.errors.insert(key, message);
    }

    /// Moves the selection by `delta`, clamped to the visible rows.
    pub fn move_selection(&mut self, delta: isize, cache: &MetadataCache) {
        let max = self.lines(cache).len().saturating_sub(1) as isize;
        self.selected = (self.selected as isize + delta).clamp(0, max) as usize;
    }

    fn select_parent(&mut self, lines: &[TreeLine]) {
        let Some(depth) = lines.get(self.selected).map(|l| l.row.depth) else {
            return;
        };
        if let Some(i) = lines[..self.selected]
            .iter()
            .rposition(|l| l.row.depth < depth)
        {
            self.selected = i;
        }
    }

    /// Handles a key press and reports what the app should do.
    pub fn handle_key(&mut self, key: KeyEvent, cache: &MetadataCache) -> DbTreeAction {
        if key.kind == KeyEventKind::Release {
            return DbTreeAction::None;
        }
        let plain = (key.modifiers - KeyModifiers::SHIFT).is_empty();
        let lines = self.lines(cache);
        self.selected = self.selected.min(lines.len().saturating_sub(1));
        let sel = lines.get(self.selected);
        let conn = sel.map(|l| l.conn.clone());
        let toggle = |this: &mut Self| match sel.and_then(|l| l.row.key.as_ref()) {
            Some(k) => match this.toggle(k, cache) {
                Some((conn, request)) => DbTreeAction::Request { conn, request },
                None => DbTreeAction::None,
            },
            None => DbTreeAction::None,
        };
        match key.code {
            KeyCode::Char(_) if !plain => {}
            KeyCode::Up => self.move_selection(-1, cache),
            KeyCode::Down => self.move_selection(1, cache),
            KeyCode::Enter => return toggle(self),
            KeyCode::Right => {
                if sel.is_some_and(|l| l.row.expandable && !l.row.expanded) {
                    return toggle(self);
                }
            }
            KeyCode::Left => {
                if sel.is_some_and(|l| l.row.expanded) {
                    return toggle(self);
                }
                self.select_parent(&lines);
            }
            KeyCode::Char('a') => return DbTreeAction::NewConnection,
            KeyCode::Char('e') => return conn.map_or(DbTreeAction::None, DbTreeAction::Edit),
            KeyCode::Char('d') => return conn.map_or(DbTreeAction::None, DbTreeAction::Delete),
            KeyCode::Char('R') => return conn.map_or(DbTreeAction::None, DbTreeAction::Reload),
            _ => {}
        }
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
}

impl Widget for DbTreePanel<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let t = self.theme;
        let border = if self.focused {
            t.border_focused
        } else {
            t.border
        };
        let block = Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(border))
            .title(Span::styled(
                format!(" {} ", tr(Msg::DbTreeTitle)),
                Style::default().fg(t.accent),
            ));
        let inner = block.inner(area);
        block.render(area, buf);
        if inner.height == 0 || inner.width == 0 {
            return;
        }
        let s = self.state;
        let rows = s.rows(self.cache);
        if rows.is_empty() {
            Line::styled(tr(Msg::DbTreeEmpty), Style::default().fg(t.dim)).render(inner, buf);
            return;
        }
        let selected = s.selected.min(rows.len() - 1);
        let h = inner.height as usize;
        let offset = (selected + 1).saturating_sub(h);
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
            let mut style = Style::default().fg(base);
            if matches!(r.key, Some(NodeKey::Conn(_))) {
                style = style.add_modifier(Modifier::BOLD);
            }
            spans.push(Span::styled(r.label.clone(), style));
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
        }
    }
}

fn folder_leaves(
    folder: FolderKind,
    d: &crate::db::types::TableDetail,
) -> Vec<(String, &'static str)> {
    match folder {
        FolderKind::Columns => d
            .columns
            .iter()
            .map(|c| {
                (
                    format!("{}  {}", c.name, c.type_name),
                    if c.primary_key { "🔑" } else { "" },
                )
            })
            .collect(),
        FolderKind::Keys => {
            let pk: Vec<&str> = d
                .columns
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
                (label, "")
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::connections::{ConnectionConfig, ConnectionParams};
    use crate::db::types::*;
    use crate::db::worker::{MetadataRequest, MetadataResponse};
    use crate::db::DbError;
    use crate::i18n::{self, Locale};
    use crate::metadata::MetadataCache;

    fn conn() -> ConnectionConfig {
        ConnectionConfig {
            id: "c1".into(),
            name: "Local".into(),
            kind: DriverKind::Sqlite,
            production: false,
            params: ConnectionParams::Sqlite {
                path: "x.db".into(),
            },
        }
    }

    fn ckey() -> NodeKey {
        NodeKey::Conn("c1".into())
    }
    fn skey() -> NodeKey {
        NodeKey::Schema {
            conn: "c1".into(),
            schema: "main".into(),
        }
    }
    fn tkey() -> NodeKey {
        NodeKey::Table {
            conn: "c1".into(),
            schema: "main".into(),
            table: "orders".into(),
        }
    }
    fn fkey(folder: FolderKind) -> NodeKey {
        NodeKey::Folder {
            conn: "c1".into(),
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
                },
                ColumnInfo {
                    name: "customer_id".into(),
                    type_name: "INTEGER".into(),
                    nullable: false,
                    primary_key: false,
                },
            ],
            indexes: vec![IndexInfo {
                name: "idx_orders_customer".into(),
                columns: vec!["customer_id".into()],
                unique: false,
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
        cache.apply("c1", resp.clone());
        tree.on_metadata("c1", &Ok(resp));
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
            Some(("c1".to_string(), MetadataRequest::Schemas))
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
                "c1".to_string(),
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
            "c1",
            MetadataResponse::Schemas(vec![SchemaInfo {
                name: "main".into(),
            }]),
        );
        cache.apply(
            "c1",
            MetadataResponse::Tables {
                schema: "main".into(),
                tables: vec![info("orders", TableType::Table), info("v", TableType::View)],
            },
        );
        cache.apply("c1", MetadataResponse::Table(orders()));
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
        assert!(l.contains(&"v (view)".to_string()), "{l:?}");
        assert!(
            l.contains(&"colunas".to_string())
                && l.contains(&"chaves".to_string())
                && l.contains(&"índices".to_string())
        );
    }

    #[test]
    fn tree_expanding_table_without_detail_requests_it() {
        let mut tree = DbTree::default();
        let mut cache = MetadataCache::default();
        tree.set_connections(&[conn()]);
        cache.apply(
            "c1",
            MetadataResponse::Schemas(vec![SchemaInfo {
                name: "main".into(),
            }]),
        );
        cache.apply(
            "c1",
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
                "c1".to_string(),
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
        tree.on_metadata("c1", &Err(DbError::Connect("no such file".into())));
        let rows = tree.rows(&cache);
        assert!(!rows[0].loading);
        assert!(rows[0].error.as_deref().unwrap().contains("no such file"));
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
    fn keys_emit_actions() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let k = |c| KeyEvent::new(c, KeyModifiers::NONE);
        let mut tree = DbTree::default();
        let cache = MetadataCache::default();
        tree.set_connections(&[conn()]);
        assert_eq!(
            tree.handle_key(k(KeyCode::Char('e')), &cache),
            DbTreeAction::Edit("c1".into())
        );
        assert_eq!(
            tree.handle_key(k(KeyCode::Char('d')), &cache),
            DbTreeAction::Delete("c1".into())
        );
        assert_eq!(
            tree.handle_key(k(KeyCode::Char('R')), &cache),
            DbTreeAction::Reload("c1".into())
        );
        assert_eq!(
            tree.handle_key(k(KeyCode::Char('a')), &cache),
            DbTreeAction::NewConnection
        );
        assert_eq!(
            tree.handle_key(k(KeyCode::Enter), &cache),
            DbTreeAction::Request {
                conn: "c1".into(),
                request: MetadataRequest::Schemas
            }
        );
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
        }
        .render(area, &mut buf);
        let text: String = (0..5)
            .map(|y| (0..30).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Bancos"), "{text}");
        assert!(text.contains("Local"), "{text}");
    }
}
