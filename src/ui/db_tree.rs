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

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Borders, Widget};

use crossterm::event::KeyEvent;

use crate::app::nav::{half, Nav, NavInput};
use crate::config::connections::ConnectionConfig;
use crate::db::worker::{MetadataRequest, MetadataResponse};
use crate::db::DbError;
use crate::fuzzy::{fold, with_ancestors};
use crate::i18n::{tr, Msg};
use crate::metadata::MetadataCache;
use crate::ui::input_line::{InputOutcome, LineInput};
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
                .unwrap_or_else(|| NodeKey::Conn(lines[i].conn.clone())),
            label: row.label.clone(),
        },
    }
}

/// The tree node a metadata request loads, if it loads one.
fn request_node(conn: &str, request: &MetadataRequest) -> Option<NodeKey> {
    let conn = conn.to_string();
    Some(match request {
        MetadataRequest::Schemas => NodeKey::Conn(conn),
        MetadataRequest::Tables { schema } => NodeKey::Schema {
            conn,
            schema: schema.clone(),
        },
        MetadataRequest::Table { schema, table } => NodeKey::Table {
            conn,
            schema: schema.clone(),
            table: table.clone(),
        },
        MetadataRequest::Databases | MetadataRequest::ForeignKeys { .. } => return None,
    })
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
        let all = self.all_lines(cache);
        let Some(f) = self.filter.as_ref().filter(|f| !f.text.is_empty()) else {
            return all;
        };
        let needle = fold(&f.text);
        let matched: Vec<bool> = all
            .iter()
            .map(|l| fold(&l.row.label).contains(&needle))
            .collect();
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

    /// Drops the filter; the selected row stays selected.
    pub fn clear_filter(&mut self) {
        self.filter = None;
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

    fn all_lines(&self, cache: &MetadataCache) -> Vec<TreeLine> {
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
    /// Success clears the node's loading flag (the data itself lives in the
    /// [`MetadataCache`]). A failure is attached to that node only, which is
    /// collapsed again so that expanding retries.
    pub fn on_metadata(
        &mut self,
        conn: &str,
        request: &MetadataRequest,
        result: &Result<MetadataResponse, DbError>,
    ) {
        let Some(key) = request_node(conn, request) else {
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
    pub fn abandon(&mut self, conn: &str, request: &MetadataRequest) {
        if let Some(key) = request_node(conn, request) {
            self.loading.remove(&key);
            self.expanded.remove(&key);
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
            Some((conn, request)) => DbTreeAction::Request { conn, request },
            None => DbTreeAction::None,
        }
    }

    /// Id of the connection the selected row belongs to.
    pub fn selected_conn(&self, cache: &MetadataCache) -> Option<String> {
        let lines = self.lines(cache);
        let idx = self.resolve(&lines);
        lines.get(idx).map(|l| l.conn.clone())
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
    use crate::config::connections::{ConnectionConfig, ConnectionParams, TxDefault};
    use crate::db::types::*;
    use crate::db::worker::{MetadataRequest, MetadataResponse};
    use crate::db::DbError;
    use crate::i18n::{self, tr, trf, Locale, Msg};
    use crate::metadata::MetadataCache;

    fn conn() -> ConnectionConfig {
        ConnectionConfig {
            id: "c1".into(),
            name: "Local".into(),
            kind: DriverKind::Sqlite,
            production: false,
            transactions: TxDefault::Default,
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
        let req = match &resp {
            MetadataResponse::Schemas(_) => MetadataRequest::Schemas,
            MetadataResponse::Tables { schema, .. } => MetadataRequest::Tables {
                schema: schema.clone(),
            },
            _ => unreachable!("test helper"),
        };
        tree.on_metadata("c1", &req, &Ok(resp));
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
        assert!(l.contains(&format!("v {}", tr(Msg::ViewSuffix))), "{l:?}");
        assert!(
            l.contains(&tr(Msg::FolderColumns).to_string())
                && l.contains(&tr(Msg::FolderKeys).to_string())
                && l.contains(&tr(Msg::FolderIndexes).to_string())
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
        tree.on_metadata(
            "c1",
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
                conn: "c1".into(),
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
                conn: "c1".into(),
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
            "c1",
            MetadataResponse::Schemas(vec![SchemaInfo {
                name: "main".into(),
            }]),
        );
        tree.toggle(&ckey(), &cache);
        tree.toggle(&skey(), &cache); // Tables{main} loading
        cache.apply(
            "c1",
            MetadataResponse::Tables {
                schema: "main".into(),
                tables: vec![info("orders", TableType::Table)],
            },
        );
        // Table request goes out while the Tables answer is still in flight.
        tree.loading.insert(tkey());
        tree.expanded.insert(tkey());
        tree.on_metadata(
            "c1",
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
            "c1",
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
        cache.apply("a", resp.clone());
        tree.on_metadata("a", &MetadataRequest::Schemas, &Ok(resp));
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
            "c1",
            MetadataResponse::Schemas(vec![SchemaInfo {
                name: "main".into(),
            }]),
        );
        cache.apply(
            "c1",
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
}
