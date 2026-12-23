//! Client-side cache of database metadata, keyed by connection and
//! database ([`MetaKey`]).
//!
//! Independent of the Databases tree so that autocomplete can reuse it.

use std::collections::HashMap;

use crate::config::connections::{ConnectionConfig, ConnectionParams};
use crate::db::types::{ColumnInfo, ForeignKey, SchemaInfo, TableColumns, TableDetail, TableInfo};
use crate::db::worker::{MetadataRequest, MetadataResponse};

/// What a metadata worker (and its cached answers) is about: a connection
/// and, for engines with a database level (PostgreSQL), one database of
/// it. Engines without that level always use `database: None`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MetaKey {
    /// Connection id.
    pub conn: String,
    /// The database the worker is connected to (`None`: the connection
    /// itself, for engines without a database level).
    pub database: Option<String>,
}

impl MetaKey {
    /// The key of `conn` and `database`.
    pub fn new(conn: &str, database: Option<&str>) -> Self {
        MetaKey {
            conn: conn.to_owned(),
            database: database.map(str::to_owned),
        }
    }

    /// The key whose worker answers connection-level requests of `cfg`:
    /// its default database for engines with a database level (the list
    /// of databases is asked there), the connection otherwise.
    pub fn home(cfg: &ConnectionConfig) -> Self {
        MetaKey {
            conn: cfg.id.clone(),
            database: default_database(cfg),
        }
    }
}

/// Whether the Databases tree shows a database level under `cfg`. Known
/// from the engine, before any connection is made.
pub fn has_database_level(cfg: &ConnectionConfig) -> bool {
    cfg.kind.caps().database_level
}

/// The database a connection with a database level opens when none is
/// chosen: its configured database or, like libpq (and the PostgreSQL
/// driver), the user name. `None` for engines without a database level.
pub fn default_database(cfg: &ConnectionConfig) -> Option<String> {
    if !has_database_level(cfg) {
        return None;
    }
    match &cfg.params {
        ConnectionParams::Network { user, database, .. } => {
            Some(database.clone().unwrap_or_else(|| user.clone()))
        }
        ConnectionParams::Sqlite { .. } => None,
    }
}

/// How far the metadata of one schema, or the description of one table, has
/// loaded, for autocomplete (the Databases tree ignores it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadState {
    /// Asked for (or never asked): not complete yet.
    Pending,
    /// Its tables, columns and foreign keys all arrived (its tables, on a
    /// key that loads only those: see [`MetadataCache::set_tables_only`]);
    /// of a table, its description did.
    Loaded,
    /// Loading failed; the message says why.
    Failed(String),
    /// Loading needs a password or an SSH tunnel that only an explicit
    /// action may ask for.
    NeedsLogin,
}

/// Which of the answers that make a schema [`LoadState::Loaded`] arrived
/// since the last refresh.
#[derive(Debug, Default, Clone, Copy)]
struct Arrived {
    tables: bool,
    columns: bool,
    fks: bool,
}

impl Arrived {
    fn all(self) -> bool {
        self.tables && self.columns && self.fks
    }
}

/// What is cached about one schema, with the lookup indexes built from it
/// (rebuilt whenever an answer changes the data, never on read).
#[derive(Debug, Default)]
struct SchemaMeta {
    tables: Option<Vec<TableInfo>>,
    columns: Option<Vec<TableColumns>>,
    fks: Option<Vec<ForeignKey>>,
    state: Option<LoadState>,
    arrived: Arrived,
    /// Lowercased table name -> positions in `tables`, in list order.
    tables_by_folded: HashMap<String, Vec<usize>>,
    /// Table name -> position in `columns`.
    columns_by_table: HashMap<String, usize>,
    /// (position in `tables`, position in `columns`) of each table that is
    /// not a partition and has columns, in table order.
    table_columns: Vec<(usize, usize)>,
    /// The distinct column names of `columns`.
    names: NameIndex,
    /// The names that a table of `table_columns` has, in order of first
    /// appearance. Column names repeat across tables (`id`, `name`):
    /// completion matches each name once.
    name_order: Vec<u32>,
    /// Where each name's columns start in `occ`, plus the end.
    occ_at: Vec<u32>,
    /// The columns of the tables of `table_columns` grouped by name, each
    /// group in table order, as (position in `table_columns`, position in
    /// that table's columns).
    occ: Vec<(u32, u32)>,
    /// Referencing table -> positions in `fks`.
    fks_by_from: HashMap<String, Vec<usize>>,
    /// How many times the column-name index was built (for tests).
    index_builds: u32,
}

/// The distinct column names of a schema's columns, folded for completion
/// (see [`Catalog::column_names_by_word`]). Built when the columns change,
/// never on read.
#[derive(Debug, Default)]
struct NameIndex {
    /// Each name's first column: (position in the schema's columns,
    /// position in that table's columns).
    first: Vec<(u32, u32)>,
    /// Where the names of each table's columns start in `ids`, plus the
    /// end.
    ids_at: Vec<u32>,
    /// The name of every column, table by table.
    ids: Vec<u32>,
    /// The names, [`fold`](crate::fuzzy::fold)ed, one after another: name
    /// `i` is `folded[spans[i]..spans[i + 1]]`.
    folded: String,
    spans: Vec<u32>,
    /// (name, byte of `folded`) of each word start of each name (see
    /// [`fold_words`](crate::fuzzy::fold_words)), by name then byte.
    words: Vec<(u32, u32)>,
}

/// A position in a metadata list as stored in the indexes (they hold far
/// fewer than `u32::MAX` items).
fn at(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

impl NameIndex {
    fn new(columns: &[TableColumns]) -> NameIndex {
        let total = columns.iter().map(|t| t.columns.len()).sum();
        let mut ix = NameIndex {
            ids_at: Vec::with_capacity(columns.len() + 1),
            ids: Vec::with_capacity(total),
            ..NameIndex::default()
        };
        let mut by_name: HashMap<&str, u32, NameHasher> =
            HashMap::with_capacity_and_hasher(total.min(1 << 20), NameHasher::default());
        for (c, t) in columns.iter().enumerate() {
            ix.ids_at.push(at(ix.ids.len()));
            for (k, col) in t.columns.iter().enumerate() {
                let id = *by_name.entry(&col.name).or_insert_with(|| {
                    let id = at(ix.first.len());
                    ix.first.push((at(c), at(k)));
                    ix.spans.push(at(ix.folded.len()));
                    let words = &mut ix.words;
                    crate::fuzzy::fold_words(&col.name, &mut ix.folded, |b| {
                        words.push((id, at(b)));
                    });
                    id
                });
                ix.ids.push(id);
            }
        }
        ix.ids_at.push(at(ix.ids.len()));
        ix.spans.push(at(ix.folded.len()));
        ix
    }

    /// The names of the columns of table `c` of the schema's columns.
    fn ids_of(&self, c: usize) -> &[u32] {
        match (self.ids_at.get(c), self.ids_at.get(c + 1)) {
            (Some(&a), Some(&b)) => &self.ids[a as usize..b as usize],
            _ => &[],
        }
    }
}

/// FxHash (rustc's): hashing the column names of a large schema with the
/// default SipHash costs more than the rest of the index. Names come from
/// the database, not from an attacker.
#[derive(Default, Clone, Copy)]
struct FxHasher(u64);

impl std::hash::Hasher for FxHasher {
    fn write(&mut self, bytes: &[u8]) {
        const K: u64 = 0xf135_7aea_2e62_a9c5;
        let (chunks, rest) = bytes.as_chunks::<8>();
        for c in chunks {
            let w = u64::from_le_bytes(*c);
            self.0 = (self.0 ^ w).wrapping_mul(K);
        }
        for &b in rest {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(K);
        }
    }

    fn write_u8(&mut self, b: u8) {
        self.write(&[b]);
    }

    fn finish(&self) -> u64 {
        self.0.rotate_left(26)
    }
}

type NameHasher = std::hash::BuildHasherDefault<FxHasher>;

impl SchemaMeta {
    /// Stores the schema's tables; an answer equal to the cached one
    /// changes nothing.
    fn set_tables(&mut self, tables: Vec<TableInfo>) {
        self.arrived.tables = true;
        if self.tables.as_ref() == Some(&tables) {
            return;
        }
        self.tables_by_folded.clear();
        for (i, t) in tables.iter().enumerate() {
            self.tables_by_folded
                .entry(t.name.to_lowercase())
                .or_default()
                .push(i);
        }
        self.tables = Some(tables);
        self.pair_columns();
    }

    /// Stores the schema's columns and indexes their names; an answer
    /// equal to the cached one changes nothing.
    fn set_columns(&mut self, columns: Vec<TableColumns>) {
        self.arrived.columns = true;
        if self.columns.as_ref() == Some(&columns) {
            return;
        }
        self.columns_by_table = columns
            .iter()
            .enumerate()
            .map(|(i, t)| (t.table.clone(), i))
            .collect();
        self.names = NameIndex::new(&columns);
        self.index_builds += 1;
        self.columns = Some(columns);
        self.pair_columns();
    }

    fn set_fks(&mut self, fks: Vec<ForeignKey>) {
        self.fks_by_from.clear();
        for (i, fk) in fks.iter().enumerate() {
            self.fks_by_from
                .entry(fk.from_table.clone())
                .or_default()
                .push(i);
        }
        self.fks = Some(fks);
        self.arrived.fks = true;
    }

    /// Rebuilds [`table_columns`](Self::table_columns) and the grouping of
    /// their columns by name ([`name_order`](Self::name_order),
    /// [`occ`](Self::occ)) from the tables and the name index, whenever
    /// either changes. Linear in the columns, no string hashed: the names
    /// themselves are indexed only when the columns change.
    fn pair_columns(&mut self) {
        let tables = self.tables.as_deref().unwrap_or_default();
        self.table_columns = tables
            .iter()
            .enumerate()
            .filter(|(_, t)| t.partition_of.is_none())
            .filter_map(|(i, t)| Some((i, *self.columns_by_table.get(&t.name)?)))
            .collect();
        let names = &self.names;
        let mut count = vec![0u32; names.first.len()];
        self.name_order.clear();
        for &(_, c) in &self.table_columns {
            for &id in names.ids_of(c) {
                let n = &mut count[id as usize];
                if *n == 0 {
                    self.name_order.push(id);
                }
                *n += 1;
            }
        }
        self.occ_at.clear();
        self.occ_at.reserve(count.len() + 1);
        let mut total = 0;
        for n in &mut count {
            self.occ_at.push(total);
            // From here on, where the name's next column goes.
            let len = *n;
            *n = total;
            total += len;
        }
        self.occ_at.push(total);
        self.occ.clear();
        self.occ.resize(total as usize, (0, 0));
        for (j, &(_, c)) in self.table_columns.iter().enumerate() {
            for (k, &id) in names.ids_of(c).iter().enumerate() {
                let next = &mut count[id as usize];
                self.occ[*next as usize] = (at(j), at(k));
                *next += 1;
            }
        }
    }

    /// The columns named `id` of the tables of `table_columns`.
    fn occ_of(&self, id: u32) -> &[(u32, u32)] {
        let id = id as usize;
        match (self.occ_at.get(id), self.occ_at.get(id + 1)) {
            (Some(&a), Some(&b)) => &self.occ[a as usize..b as usize],
            _ => &[],
        }
    }

    /// The name `id` of the name index.
    fn name(&self, id: u32) -> &str {
        let (c, k) = self.names.first[id as usize];
        let columns = self.columns.as_deref().unwrap_or_default();
        &columns[c as usize].columns[k as usize].name
    }

    fn columns_of(&self, table: &str) -> Option<&[ColumnInfo]> {
        let i = *self.columns_by_table.get(table)?;
        Some(&self.columns.as_deref()?[i].columns)
    }

    /// The table called `name` exactly, or else (with `fold`) whatever its
    /// case; `folded` is `name` lowercased.
    fn find_table(&self, name: &str, folded: &str, fold: bool) -> Option<&TableInfo> {
        let tables = self.tables.as_deref()?;
        let mut found = self
            .tables_by_folded
            .get(folded)?
            .iter()
            .map(|&i| &tables[i]);
        if fold {
            found.next()
        } else {
            found.find(|t| t.name == name)
        }
    }
}

/// Where foreign keys point: referenced schema -> referenced table ->
/// (referencing schema, position in its foreign keys).
type FksTo = HashMap<String, HashMap<String, Vec<(String, usize)>>>;

#[derive(Debug, Default)]
struct ConnMeta {
    generation: u64,
    /// The lowest generation whose descriptions of single tables are still
    /// taken (see [`MetadataCache::detail_generation`]).
    detail_generation: u64,
    databases: Option<Vec<String>>,
    schemas: Option<Vec<SchemaInfo>>,
    search_path: Option<Vec<String>>,
    by_schema: HashMap<String, SchemaMeta>,
    /// The descriptions of single tables, by (schema, table).
    details: HashMap<(String, String), TableDetail>,
    /// How far each of them has loaded, for autocomplete.
    detail_states: HashMap<(String, String), LoadState>,
    /// Foreign keys of every schema of the key, by what they reference.
    fks_to: FksTo,
    /// Whether a schema of the key is [`LoadState::Loaded`] once its
    /// tables arrive, without columns or foreign keys (see
    /// [`MetadataCache::set_tables_only`]).
    tables_only: bool,
}

impl ConnMeta {
    fn detail_state(&self, schema: &str, table: &str) -> Option<&LoadState> {
        self.detail_states
            .get(&(schema.to_string(), table.to_string()))
    }

    /// Rebuilds [`fks_to`](Self::fks_to) from every schema's foreign keys.
    fn index_fks_to(&mut self) {
        let mut to = FksTo::new();
        for (schema, meta) in &self.by_schema {
            for (i, fk) in meta.fks.iter().flatten().enumerate() {
                to.entry(fk.to_schema.clone())
                    .or_default()
                    .entry(fk.to_table.clone())
                    .or_default()
                    .push((schema.clone(), i));
            }
        }
        self.fks_to = to;
    }

    /// Makes `schema` [`LoadState::Loaded`] once its tables, columns and
    /// foreign keys all arrived since the last refresh (only its tables,
    /// on a key marked [`tables_only`](Self::tables_only)).
    fn update_state(&mut self, schema: &str) {
        let tables_only = self.tables_only;
        if let Some(meta) = self.by_schema.get_mut(schema) {
            if meta.arrived.all() || (tables_only && meta.arrived.tables) {
                meta.state = Some(LoadState::Loaded);
            }
        }
    }
}

/// Metadata answers received so far, per connection and database.
///
/// Each [`MetaKey`] has a generation: requests are sent with the current
/// one, and [`apply`](Self::apply) drops answers to requests sent before a
/// [`clear`](Self::clear) or [`refresh`](Self::refresh) (which leaves those
/// about a single table, see [`detail_generation`](Self::detail_generation)).
#[derive(Debug, Default)]
pub struct MetadataCache {
    entries: HashMap<MetaKey, ConnMeta>,
    /// The lowest generation of every key of a connection, raised by
    /// [`clear_conn`](Self::clear_conn) (it covers keys with nothing
    /// cached yet).
    conn_floor: HashMap<String, u64>,
}

impl MetadataCache {
    /// The current generation of `key`; 0 until it is first cleared or
    /// refreshed.
    pub fn generation(&self, key: &MetaKey) -> u64 {
        let own = self.entries.get(key).map_or(0, |m| m.generation);
        let floor = self.conn_floor.get(&key.conn).copied().unwrap_or(0);
        own.max(floor)
    }

    /// The entry of `key`, created (at its current generation) if needed.
    fn entry(&mut self, key: &MetaKey) -> &mut ConnMeta {
        let generation = self.generation(key);
        self.entries.entry(key.clone()).or_insert_with(|| ConnMeta {
            generation,
            detail_generation: generation,
            ..ConnMeta::default()
        })
    }

    /// The lowest generation an answer describing a single table of `key`
    /// may have been asked at. It does not depend on the lists, so a
    /// [`refresh`](Self::refresh) leaves it: only
    /// [`forget_details`](Self::forget_details) or a clear raise it.
    pub fn detail_generation(&self, key: &MetaKey) -> u64 {
        let own = self.entries.get(key).map_or(0, |m| m.detail_generation);
        let floor = self.conn_floor.get(&key.conn).copied().unwrap_or(0);
        own.max(floor)
    }

    /// Whether the answer to `request`, asked for `key` at `generation`, is
    /// still taken by [`apply`](Self::apply).
    pub fn takes(&self, key: &MetaKey, generation: u64, request: &MetadataRequest) -> bool {
        generation
            >= match request {
                MetadataRequest::Table { .. } => self.detail_generation(key),
                _ => self.generation(key),
            }
    }

    /// Stores a metadata answer from the worker of `key`, to a request
    /// sent at `generation`, replacing older data it covers. Returns
    /// `false`, changing nothing, when the request was sent before the
    /// key's last clear or refresh (the description of a single table:
    /// before [`detail_generation`](Self::detail_generation)). The list of
    /// databases belongs to the connection (see
    /// [`databases`](Self::databases)), whichever database's worker
    /// answered it.
    pub fn apply(&mut self, key: &MetaKey, generation: u64, resp: MetadataResponse) -> bool {
        let lowest = match resp {
            MetadataResponse::Table(_) => self.detail_generation(key),
            _ => self.generation(key),
        };
        if generation < lowest {
            return false;
        }
        if let MetadataResponse::Databases(dbs) = resp {
            self.entry(&MetaKey::new(&key.conn, None)).databases = Some(dbs);
            return true;
        }
        let meta = self.entry(key);
        match resp {
            MetadataResponse::Databases(_) => {}
            MetadataResponse::Schemas(schemas) => meta.schemas = Some(schemas),
            MetadataResponse::SearchPath(path) => meta.search_path = Some(path),
            MetadataResponse::Table(detail) => {
                let key = (detail.table.schema.clone(), detail.table.name.clone());
                meta.detail_states.insert(key.clone(), LoadState::Loaded);
                meta.details.insert(key, detail);
            }
            MetadataResponse::Tables { schema, tables } => {
                meta.by_schema
                    .entry(schema.clone())
                    .or_default()
                    .set_tables(tables);
                meta.update_state(&schema);
            }
            MetadataResponse::Columns { schema, columns } => {
                meta.by_schema
                    .entry(schema.clone())
                    .or_default()
                    .set_columns(columns);
                meta.update_state(&schema);
            }
            MetadataResponse::ForeignKeys { schema, fks } => {
                meta.by_schema
                    .entry(schema.clone())
                    .or_default()
                    .set_fks(fks);
                meta.index_fks_to();
                meta.update_state(&schema);
            }
        }
        true
    }

    /// Cached database names of connection `conn_id`, if loaded.
    pub fn databases(&self, conn_id: &str) -> Option<&[String]> {
        self.entries
            .get(&MetaKey::new(conn_id, None))?
            .databases
            .as_deref()
    }

    /// Cached schemas, if loaded.
    pub fn schemas(&self, key: &MetaKey) -> Option<&[SchemaInfo]> {
        self.entries.get(key)?.schemas.as_deref()
    }

    /// Cached search path of the worker of `key`, if loaded.
    pub fn search_path(&self, key: &MetaKey) -> Option<&[String]> {
        self.entries.get(key)?.search_path.as_deref()
    }

    fn schema(&self, key: &MetaKey, schema: &str) -> Option<&SchemaMeta> {
        self.entries.get(key)?.by_schema.get(schema)
    }

    /// Cached tables and views of a schema, if loaded.
    pub fn tables(&self, key: &MetaKey, schema: &str) -> Option<&[TableInfo]> {
        self.schema(key, schema)?.tables.as_deref()
    }

    /// Cached columns of a table, from the columns of its whole schema
    /// ([`MetadataResponse::Columns`]), if loaded.
    pub fn columns(&self, key: &MetaKey, schema: &str, table: &str) -> Option<&[ColumnInfo]> {
        self.schema(key, schema)?.columns_of(table)
    }

    /// Cached foreign keys of a schema, if loaded.
    pub fn foreign_keys(&self, key: &MetaKey, schema: &str) -> Option<&[ForeignKey]> {
        self.schema(key, schema)?.fks.as_deref()
    }

    /// Cached description of a table, if loaded.
    pub fn table(&self, key: &MetaKey, schema: &str, table: &str) -> Option<&TableDetail> {
        self.entries
            .get(key)?
            .details
            .get(&(schema.to_string(), table.to_string()))
    }

    /// How far the description of `table` has loaded, if anything set or loaded it (of a
    /// MongoDB collection, its sampled fields).
    pub fn detail_state(&self, key: &MetaKey, schema: &str, table: &str) -> Option<&LoadState> {
        self.entries.get(key)?.detail_state(schema, table)
    }

    /// Sets how far the description of `table` has loaded (the app marks what completion asks
    /// for and what failed; [`apply`](Self::apply) marks what loaded).
    pub fn set_detail_state(&mut self, key: &MetaKey, schema: &str, table: &str, state: LoadState) {
        let table = (schema.to_string(), table.to_string());
        self.entry(key).detail_states.insert(table, state);
    }

    /// Forgets how far the description of `table` has loaded, as if never asked: the next use
    /// asks for it again. The description, if any, stays cached.
    pub fn forget_detail_state(&mut self, key: &MetaKey, schema: &str, table: &str) {
        if let Some(m) = self.entries.get_mut(key) {
            let table = (schema.to_string(), table.to_string());
            m.detail_states.remove(&table);
        }
    }

    /// [`forget_detail_state`](Self::forget_detail_state) of every table of `key`, except the
    /// ones still loading, whose requests are to be sent again: answers to those sent before the
    /// current generation are no longer taken.
    pub fn forget_details(&mut self, key: &MetaKey) {
        let generation = self.generation(key);
        if let Some(m) = self.entries.get_mut(key) {
            m.detail_generation = generation;
            m.detail_states.retain(|_, s| *s == LoadState::Pending);
        }
    }

    /// The (schema, table) of each description of `key` whose state is one `matches` takes.
    pub fn details_where(
        &self,
        key: &MetaKey,
        matches: impl Fn(&(String, String), &LoadState) -> bool,
    ) -> Vec<(String, String)> {
        let states = self.entries.get(key).map(|m| &m.detail_states);
        let states = states.into_iter().flatten();
        states
            .filter(|(table, state)| matches(table, state))
            .map(|(table, _)| table.clone())
            .collect()
    }

    /// How far `schema` has loaded, if anything set or loaded it.
    pub fn schema_state(&self, key: &MetaKey, schema: &str) -> Option<&LoadState> {
        self.schema(key, schema)?.state.as_ref()
    }

    /// Sets how far `schema` has loaded (the app marks what it asks for
    /// and what failed; [`apply`](Self::apply) marks what loaded).
    pub fn set_schema_state(&mut self, key: &MetaKey, schema: &str, state: LoadState) {
        self.entry(key)
            .by_schema
            .entry(schema.to_string())
            .or_default()
            .state = Some(state);
    }

    /// Marks `key` as one whose schemas load with their tables alone: a
    /// schema of it becomes [`LoadState::Loaded`] once its tables arrive,
    /// without waiting for columns or foreign keys (MongoDB completion
    /// asks for the collection names only). A [`clear`](Self::clear) of the
    /// key drops the mark.
    pub fn set_tables_only(&mut self, key: &MetaKey) {
        self.entry(key).tables_only = true;
    }

    /// Forgets how far `schema` has loaded, as if never asked (its
    /// request will not be answered): the next load asks for it again.
    pub fn forget_state(&mut self, key: &MetaKey, schema: &str) {
        if let Some(m) = self
            .entries
            .get_mut(key)
            .and_then(|m| m.by_schema.get_mut(schema))
        {
            m.state = None;
            m.arrived = Arrived::default();
        }
    }

    /// Starts a new generation of `key` keeping its data, which answers
    /// until newer answers replace it: loaded schemas become
    /// [`LoadState::Pending`] until their tables, columns and foreign keys
    /// all arrive again. The descriptions of single tables keep their state
    /// (see [`forget_details`](Self::forget_details)). Returns the new
    /// generation.
    pub fn refresh(&mut self, key: &MetaKey) -> u64 {
        let generation = self.generation(key) + 1;
        let meta = self.entry(key);
        meta.generation = generation;
        for schema in meta.by_schema.values_mut() {
            schema.arrived = Arrived::default();
            if schema.state == Some(LoadState::Loaded) {
                schema.state = Some(LoadState::Pending);
            }
        }
        generation
    }

    /// Drops everything cached for `key` (for a database, the
    /// connection's list of databases stays) and starts a new generation.
    pub fn clear(&mut self, key: &MetaKey) {
        let generation = self.generation(key) + 1;
        self.entries.insert(
            key.clone(),
            ConnMeta {
                generation,
                detail_generation: generation,
                ..ConnMeta::default()
            },
        );
    }

    /// Drops everything cached for connection `conn_id`, every database
    /// included, and starts a new generation for each of its keys.
    pub fn clear_conn(&mut self, conn_id: &str) {
        let newest = self
            .entries
            .iter()
            .filter(|(k, _)| k.conn == conn_id)
            .map(|(_, m)| m.generation)
            .chain(self.conn_floor.get(conn_id).copied())
            .max()
            .unwrap_or(0);
        self.entries.retain(|k, _| k.conn != conn_id);
        self.conn_floor.insert(conn_id.to_string(), newest + 1);
    }
}

/// A read-only view of the metadata of one [`MetaKey`] for autocomplete,
/// with the search path that resolves unqualified names. Every lookup
/// goes through indexes built when the answers arrived.
#[derive(Debug, Clone, Copy)]
pub struct Catalog<'a> {
    meta: Option<&'a ConnMeta>,
    search_path: &'a [String],
}

impl<'a> Catalog<'a> {
    /// The view of `key` in `cache`, resolving unqualified names through
    /// `search_path` or, with `None`, the one the worker reported.
    pub fn new(
        cache: &'a MetadataCache,
        key: &'a MetaKey,
        search_path: Option<&'a [String]>,
    ) -> Self {
        let meta = cache.entries.get(key);
        let search_path = search_path
            .or_else(|| meta.and_then(|m| m.search_path.as_deref()))
            .unwrap_or_default();
        Catalog { meta, search_path }
    }

    fn schema(&self, schema: &str) -> Option<&'a SchemaMeta> {
        self.meta?.by_schema.get(schema)
    }

    /// The schemas unqualified names resolve against, in order.
    pub fn search_path(&self) -> &'a [String] {
        self.search_path
    }

    /// Whether the list of schemas loaded.
    pub fn schemas_listed(&self) -> bool {
        self.meta.is_some_and(|m| m.schemas.is_some())
    }

    /// Every schema (empty until loaded).
    pub fn schemas(&self) -> &'a [SchemaInfo] {
        self.meta
            .and_then(|m| m.schemas.as_deref())
            .unwrap_or_default()
    }

    /// The tables and views of `schema`, partitions included (empty until
    /// loaded).
    pub fn tables(&self, schema: &str) -> &'a [TableInfo] {
        self.schema(schema)
            .and_then(|s| s.tables.as_deref())
            .unwrap_or_default()
    }

    /// The table or view `name` of `schema` or, without one, of the first
    /// schema of the search path that has it. A name with the same case
    /// wins (anywhere on the search path) over one that differs only in
    /// case.
    pub fn resolve_table(&self, schema: Option<&str>, name: &str) -> Option<&'a TableInfo> {
        let folded = name.to_lowercase();
        let find = |fold: bool| match schema {
            Some(s) => self.schema(s)?.find_table(name, &folded, fold),
            None => self
                .search_path
                .iter()
                .find_map(|s| self.schema(s)?.find_table(name, &folded, fold)),
        };
        find(false).or_else(|| find(true))
    }

    /// The columns of `table` in `schema` (empty until loaded).
    pub fn columns(&self, schema: &str, table: &str) -> &'a [ColumnInfo] {
        self.schema(schema)
            .and_then(|s| s.columns_of(table))
            .unwrap_or_default()
    }

    /// Whether `collection` (with its case) is in the list of tables of `database`, as last
    /// loaded.
    pub fn lists(&self, database: &str, collection: &str) -> bool {
        let folded = collection.to_lowercase();
        self.schema(database)
            .is_some_and(|s| s.find_table(collection, &folded, false).is_some())
    }

    /// The fields of a MongoDB `collection` of `database`, from its description (a sample of
    /// its documents); `None` until that loads, and for a collection that is not listed.
    pub fn fields(&self, database: &str, collection: &str) -> Option<&'a [ColumnInfo]> {
        if !self.lists(database, collection) {
            return None;
        }
        let table = (database.to_string(), collection.to_string());
        Some(&self.meta?.details.get(&table)?.columns)
    }

    /// How far [`fields`](Self::fields) has loaded; `None` when never asked for.
    pub fn fields_state(&self, database: &str, collection: &str) -> Option<&'a LoadState> {
        self.meta?.detail_state(database, collection)
    }

    /// The foreign keys of `table` in `schema`.
    pub fn fks_from(&self, schema: &str, table: &str) -> impl Iterator<Item = &'a ForeignKey> {
        let meta = self.schema(schema);
        let fks = meta.and_then(|m| m.fks.as_deref()).unwrap_or_default();
        meta.and_then(|m| m.fks_by_from.get(table))
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .map(move |&i| &fks[i])
    }

    /// The foreign keys that reference `table` in `schema`, from every
    /// loaded schema.
    pub fn fks_to(&self, schema: &str, table: &str) -> impl Iterator<Item = &'a ForeignKey> {
        let meta = self.meta;
        meta.and_then(|m| m.fks_to.get(schema)?.get(table))
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter_map(move |(from, i)| meta?.by_schema.get(from)?.fks.as_deref()?.get(*i))
    }

    /// How far `schema` has loaded ([`LoadState::Pending`] when never
    /// asked).
    pub fn state(&self, schema: &str) -> LoadState {
        self.schema(schema)
            .and_then(|s| s.state.clone())
            .unwrap_or(LoadState::Pending)
    }

    /// Every column of every table and view of the search path (not of
    /// partitions), with its table, schema by schema in search path order.
    pub fn all_columns(&self) -> impl Iterator<Item = (&'a TableInfo, &'a ColumnInfo)> {
        let this = *self;
        self.search_path
            .iter()
            .filter_map(move |s| this.schema(s))
            .flat_map(|s| {
                let tables = s.tables.as_deref().unwrap_or_default();
                let columns = s.columns.as_deref().unwrap_or_default();
                s.table_columns.iter().flat_map(move |&(t, c)| {
                    let table = &tables[t];
                    columns[c].columns.iter().map(move |col| (table, col))
                })
            })
    }

    /// The same columns as [`all_columns`](Self::all_columns) grouped by
    /// name: schema by schema in search path order, each column name of the
    /// schema once (in order of first appearance) with every column so
    /// named and its table, in table order. Built when the answers arrive,
    /// so that a name shared by many tables is matched once.
    pub fn column_names(&self) -> impl Iterator<Item = ColumnName<'a>> {
        self.schemas_on_path().flat_map(|s| {
            s.name_order.iter().map(move |&id| ColumnName {
                name: s.name(id),
                at: s.occ_of(id),
                schema: s,
            })
        })
    }

    /// The [`column_names`](Self::column_names) that `prefix`, already
    /// [`fold`](crate::fuzzy::fold)ed, starts by word (see
    /// [`fuzzy::word_prefix`](crate::fuzzy::word_prefix)): the whole folded
    /// name or one of its words. Each comes with whether `prefix` starts the
    /// whole name. A scan of folded names stored when the columns arrived,
    /// schema by schema in search path order, each schema's names in the
    /// order they first appear in its columns.
    pub fn column_names_by_word<'p>(
        &self,
        prefix: &'p str,
    ) -> impl Iterator<Item = (ColumnName<'a>, bool)> + 'p
    where
        'a: 'p,
    {
        let p = prefix.as_bytes();
        self.schemas_on_path().flat_map(move |s| {
            let ix = &s.names;
            let folded = ix.folded.as_bytes();
            let mut last = None;
            ix.words.iter().filter_map(move |&(id, b)| {
                let (b, end) = (b as usize, ix.spans[id as usize + 1] as usize);
                if last == Some(id) || !folded[b..end].starts_with(p) {
                    return None;
                }
                last = Some(id);
                let at = s.occ_of(id);
                if at.is_empty() {
                    return None;
                }
                let whole = b == ix.spans[id as usize] as usize;
                let name = ColumnName {
                    name: s.name(id),
                    at,
                    schema: s,
                };
                Some((name, whole))
            })
        })
    }

    /// The loaded schemas of the search path, in order.
    fn schemas_on_path(&self) -> impl Iterator<Item = &'a SchemaMeta> {
        let this = *self;
        self.search_path.iter().filter_map(move |s| this.schema(s))
    }
}

/// A column name of one schema and the columns so named (see
/// [`Catalog::column_names`]).
#[derive(Debug, Clone, Copy)]
pub struct ColumnName<'a> {
    /// The column name.
    pub name: &'a str,
    at: &'a [(u32, u32)],
    schema: &'a SchemaMeta,
}

impl<'a> ColumnName<'a> {
    /// The columns so named, with their tables, in table order.
    pub fn columns(&self) -> impl Iterator<Item = (&'a TableInfo, &'a ColumnInfo)> {
        let s = self.schema;
        let tables = s.tables.as_deref().unwrap_or_default();
        let columns = s.columns.as_deref().unwrap_or_default();
        self.at.iter().map(move |&(j, k)| {
            // Built from these lists by `pair_columns`, which runs whenever
            // either changes: the positions are in range.
            let (t, c) = s.table_columns[j as usize];
            (&tables[t], &columns[c].columns[k as usize])
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::types::{ColumnInfo, SchemaInfo, TableColumns, TableInfo, TableType};
    use crate::db::worker::MetadataResponse;

    fn table(schema: &str, name: &str) -> TableInfo {
        TableInfo {
            schema: schema.into(),
            name: name.into(),
            kind: TableType::Table,
            partition_of: None,
        }
    }

    fn tables(schema: &str, names: &[&str]) -> MetadataResponse {
        MetadataResponse::Tables {
            schema: schema.into(),
            tables: names.iter().map(|n| table(schema, n)).collect(),
        }
    }

    fn col(name: &str) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            type_name: "int".into(),
            nullable: true,
            primary_key: false,
            generated: false,
        }
    }

    fn columns(schema: &str, of: &[(&str, &[&str])]) -> MetadataResponse {
        MetadataResponse::Columns {
            schema: schema.into(),
            columns: of
                .iter()
                .map(|(t, cols)| TableColumns {
                    table: (*t).into(),
                    columns: cols.iter().map(|c| col(c)).collect(),
                })
                .collect(),
        }
    }

    fn fk(from: (&str, &str), to: (&str, &str)) -> ForeignKey {
        ForeignKey {
            name: Some(format!("{}_{}_fk", from.1, to.1)),
            from_schema: from.0.into(),
            from_table: from.1.into(),
            from_columns: vec![format!("{}_id", to.1)],
            to_schema: to.0.into(),
            to_table: to.1.into(),
            to_columns: vec!["id".into()],
        }
    }

    fn fks(schema: &str, fks: Vec<ForeignKey>) -> MetadataResponse {
        MetadataResponse::ForeignKeys {
            schema: schema.into(),
            fks,
        }
    }

    fn names(tables: Option<&[TableInfo]>) -> Vec<&str> {
        tables
            .unwrap_or_default()
            .iter()
            .map(|t| t.name.as_str())
            .collect()
    }

    fn column_names(cols: &[ColumnInfo]) -> Vec<&str> {
        cols.iter().map(|c| c.name.as_str()).collect()
    }

    fn fk_names<'a>(fks: impl Iterator<Item = &'a ForeignKey>) -> Vec<&'a str> {
        fks.filter_map(|f| f.name.as_deref()).collect()
    }

    /// `Tables`, `Columns` and `ForeignKeys` of `schema` at `generation`.
    fn load_schema(c: &mut MetadataCache, k: &MetaKey, generation: u64, schema: &str) {
        assert!(c.apply(k, generation, tables(schema, &["t"])));
        assert!(c.apply(k, generation, columns(schema, &[("t", &["a"])])));
        assert!(c.apply(k, generation, fks(schema, Vec::new())));
    }

    #[test]
    fn cache_apply_and_clear() {
        let x = MetaKey::new("x", None);
        let mut c = MetadataCache::default();
        assert!(c.schemas(&x).is_none());
        c.apply(
            &x,
            0,
            MetadataResponse::Schemas(vec![SchemaInfo {
                name: "main".into(),
            }]),
        );
        let t = TableInfo {
            schema: "main".into(),
            name: "t".into(),
            kind: TableType::Table,
            partition_of: None,
        };
        c.apply(
            &x,
            0,
            MetadataResponse::Tables {
                schema: "main".into(),
                tables: vec![t.clone()],
            },
        );
        assert_eq!(c.schemas(&x).unwrap()[0].name, "main");
        assert_eq!(c.tables(&x, "main").unwrap(), &[t]);
        assert!(c.tables(&x, "other").is_none());
        assert!(c.foreign_keys(&x, "main").is_none());
        c.apply(
            &x,
            0,
            MetadataResponse::ForeignKeys {
                schema: "main".into(),
                fks: Vec::new(),
            },
        );
        assert_eq!(c.foreign_keys(&x, "main").unwrap().len(), 0);
        c.clear(&x);
        assert!(c.schemas(&x).is_none());
    }

    #[test]
    fn cache_keyed_by_database() {
        let a = MetaKey::new("c", Some("a"));
        let b = MetaKey::new("c", Some("b"));
        let other = MetaKey::new("d", None);
        let tables = |name: &str| MetadataResponse::Tables {
            schema: "public".into(),
            tables: vec![TableInfo {
                schema: "public".into(),
                name: name.into(),
                kind: TableType::Table,
                partition_of: None,
            }],
        };
        let mut c = MetadataCache::default();
        c.apply(&a, 0, tables("in_a"));
        c.apply(&b, 0, tables("in_b"));
        c.apply(&other, 0, tables("in_d"));
        assert_eq!(c.tables(&a, "public").unwrap()[0].name, "in_a");
        assert_eq!(c.tables(&b, "public").unwrap()[0].name, "in_b");
        // The list of databases belongs to the connection, whichever
        // database's worker answered it.
        c.apply(
            &a,
            0,
            MetadataResponse::Databases(vec!["a".into(), "b".into()]),
        );
        assert_eq!(c.databases("c").unwrap(), ["a", "b"]);
        // Clearing one database keeps the other and the database list.
        c.clear(&a);
        assert!(c.tables(&a, "public").is_none());
        assert!(c.tables(&b, "public").is_some());
        assert!(c.databases("c").is_some());
        c.apply(&a, c.generation(&a), tables("in_a"));
        c.clear_conn("c");
        assert!(c.tables(&a, "public").is_none());
        assert!(c.tables(&b, "public").is_none());
        assert!(c.databases("c").is_none());
        assert!(c.tables(&other, "public").is_some());
    }

    #[test]
    fn stale_generation_is_dropped() {
        let k = MetaKey::new("c", None);
        let mut c = MetadataCache::default();
        assert_eq!(c.generation(&k), 0);
        assert!(c.apply(&k, 0, tables("public", &["a"])));
        assert_eq!(c.refresh(&k), 1);
        assert_eq!(c.generation(&k), 1);
        // An answer to a request sent before the refresh changes nothing.
        assert!(!c.apply(&k, 0, tables("public", &["late"])));
        assert_eq!(names(c.tables(&k, "public")), ["a"]);
        let cat = Catalog::new(&c, &k, None);
        assert!(cat.resolve_table(Some("public"), "late").is_none());
        assert!(c.apply(&k, 1, tables("public", &["b"])));
        assert_eq!(names(c.tables(&k, "public")), ["b"]);
        let cat = Catalog::new(&c, &k, None);
        assert!(cat.resolve_table(Some("public"), "b").is_some());
        assert!(cat.resolve_table(Some("public"), "a").is_none());
        // Other keys keep their own generation.
        assert_eq!(c.generation(&MetaKey::new("c", Some("db"))), 0);
    }

    #[test]
    fn refresh_keeps_data_until_replaced() {
        let k = MetaKey::new("c", None);
        let mut c = MetadataCache::default();
        c.set_schema_state(&k, "public", LoadState::Pending);
        load_schema(&mut c, &k, 0, "public");
        c.set_schema_state(&k, "broken", LoadState::Failed("boom".into()));
        assert_eq!(c.schema_state(&k, "public"), Some(&LoadState::Loaded));

        let g = c.refresh(&k);
        assert_eq!(g, 1);
        // The old data still answers while the new one loads.
        assert_eq!(names(c.tables(&k, "public")), ["t"]);
        assert_eq!(column_names(c.columns(&k, "public", "t").unwrap()), ["a"]);
        assert_eq!(c.schema_state(&k, "public"), Some(&LoadState::Pending));
        // Only loaded schemas go back to pending.
        assert_eq!(
            c.schema_state(&k, "broken"),
            Some(&LoadState::Failed("boom".into()))
        );

        assert!(c.apply(&k, g, tables("public", &["t", "u"])));
        assert_eq!(c.schema_state(&k, "public"), Some(&LoadState::Pending));
        assert!(c.apply(&k, g, columns("public", &[("t", &["a", "b"])])));
        assert_eq!(c.schema_state(&k, "public"), Some(&LoadState::Pending));
        assert_eq!(names(c.tables(&k, "public")), ["t", "u"]);
        assert_eq!(
            column_names(c.columns(&k, "public", "t").unwrap()),
            ["a", "b"]
        );
        assert!(c.apply(&k, g, fks("public", Vec::new())));
        assert_eq!(c.schema_state(&k, "public"), Some(&LoadState::Loaded));
    }

    /// The answer that samples `test.name`, with the fields `names`.
    fn detail(name: &str, names: &[&str]) -> MetadataResponse {
        MetadataResponse::Table(TableDetail {
            table: table("test", name),
            columns: names.iter().map(|n| col(n)).collect(),
            indexes: Vec::new(),
            foreign_keys: Vec::new(),
        })
    }

    #[test]
    fn detail_states_follow_the_answers() {
        let k = MetaKey::new("m", None);
        let mut c = MetadataCache::default();
        let state = |c: &MetadataCache, name: &str| c.detail_state(&k, "test", name).cloned();
        assert_eq!(state(&c, "a"), None);
        c.set_detail_state(&k, "test", "a", LoadState::Pending);
        c.set_detail_state(&k, "test", "b", LoadState::Pending);
        c.set_detail_state(&k, "test", "c", LoadState::Failed("no".into()));
        assert_eq!(state(&c, "a"), Some(LoadState::Pending));
        assert!(c.apply(&k, 0, detail("a", &["x"])));
        assert_eq!(state(&c, "a"), Some(LoadState::Loaded));
        assert_eq!(state(&c, "b"), Some(LoadState::Pending));
        // An answer nobody marked, as the tree's.
        assert!(c.apply(&k, 0, detail("d", &["x"])));
        assert_eq!(state(&c, "d"), Some(LoadState::Loaded));
        // Another connection has its own.
        let other = MetaKey::new("n", None);
        assert_eq!(c.detail_state(&other, "test", "a"), None);
        // A refresh keeps them; forgetting them keeps the data, and what is on its way.
        c.refresh(&k);
        assert_eq!(state(&c, "a"), Some(LoadState::Loaded));
        c.forget_details(&k);
        assert_eq!(state(&c, "a"), None);
        assert_eq!(state(&c, "b"), Some(LoadState::Pending));
        assert_eq!(state(&c, "c"), None);
        assert!(c.table(&k, "test", "a").is_some());
        c.forget_detail_state(&k, "test", "b");
        assert_eq!(state(&c, "b"), None);
        assert!(c.apply(&k, 1, detail("a", &["x"])));
        c.clear(&k);
        assert_eq!(state(&c, "a"), None);
    }

    #[test]
    fn a_detail_outlives_a_refresh_but_not_forget_details() {
        let k = MetaKey::new("m", None);
        let mut c = MetadataCache::default();
        assert_eq!(c.refresh(&k), 1);
        assert!(c.apply(&k, 0, detail("a", &["x"])), "the lists moved on");
        assert!(!c.apply(&k, 0, tables("test", &["a"])));
        c.forget_details(&k);
        assert!(!c.apply(&k, 0, detail("a", &["old"])));
        assert!(c.apply(&k, 1, detail("a", &["y"])));
        c.clear(&k);
        assert!(!c.apply(&k, 1, detail("a", &["old"])));
        assert!(c.table(&k, "test", "a").is_none());
        c.clear_conn("m");
        assert!(!c.apply(&k, 2, detail("a", &["old"])), "nothing cached");
        c.set_detail_state(&k, "test", "a", LoadState::Pending);
        assert!(!c.apply(&k, 2, detail("a", &["old"])));
        assert!(c.apply(&k, 3, detail("a", &["x"])));
    }

    #[test]
    fn catalog_gives_the_fields_of_listed_collections() {
        let k = MetaKey::new("m", None);
        let mut c = MetadataCache::default();
        assert!(c.apply(&k, 0, detail("a", &["x", "y"])));
        let fields = |c: &MetadataCache, name: &str| {
            let cat = Catalog::new(c, &k, None);
            let fields = cat.fields("test", name)?;
            Some(fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>())
        };
        assert_eq!(fields(&c, "a"), None, "not listed");
        assert!(c.apply(&k, 0, tables("test", &["a", "b"])));
        assert_eq!(fields(&c, "a").unwrap(), ["x", "y"]);
        assert_eq!(fields(&c, "b"), None, "not sampled");
        assert_eq!(fields(&c, "A"), None, "names have a case");
        assert!(c.apply(&k, 0, tables("test", &["b"])));
        assert_eq!(fields(&c, "a"), None, "dropped");
    }

    #[test]
    fn clear_bumps_generation() {
        let k = MetaKey::new("c", None);
        let mut c = MetadataCache::default();
        load_schema(&mut c, &k, 0, "public");
        c.clear(&k);
        assert!(c.tables(&k, "public").is_none());
        assert!(c.columns(&k, "public", "t").is_none());
        assert!(c.schema_state(&k, "public").is_none());
        assert_eq!(c.generation(&k), 1);
        assert!(!c.apply(&k, 0, tables("public", &["late"])));
        assert!(c.tables(&k, "public").is_none());
        assert!(c.apply(&k, 1, tables("public", &["t"])));

        // Every key of a connection moves on, even one with nothing
        // cached yet whose answer is still on its way.
        let a = MetaKey::new("c", Some("a"));
        let never = MetaKey::new("c", Some("never"));
        assert!(c.apply(&a, 0, tables("public", &["t"])));
        c.clear_conn("c");
        assert!(c.tables(&k, "public").is_none());
        assert!(c.tables(&a, "public").is_none());
        assert!(c.generation(&k) > 1);
        assert!(c.generation(&a) > 0);
        assert!(c.generation(&never) > 0);
        assert!(!c.apply(&a, 0, tables("public", &["late"])));
        assert!(!c.apply(&never, 0, tables("public", &["late"])));
        assert!(c.tables(&never, "public").is_none());
        let g = c.generation(&a);
        assert!(c.apply(&a, g, tables("public", &["t"])));
        // `clear` after `clear_conn` still moves on.
        c.clear(&a);
        assert_eq!(c.generation(&a), g + 1);
    }

    #[test]
    fn catalog_resolves_through_search_path() {
        let k = MetaKey::new("c", None);
        let mut c = MetadataCache::default();
        c.apply(
            &k,
            0,
            MetadataResponse::SearchPath(vec!["app".into(), "public".into()]),
        );
        c.apply(&k, 0, tables("public", &["users", "Orders", "items"]));
        c.apply(&k, 0, tables("app", &["users", "ITEMS"]));
        assert_eq!(c.search_path(&k).unwrap(), ["app", "public"]);
        let cat = Catalog::new(&c, &k, None);
        assert_eq!(cat.search_path(), ["app", "public"]);
        let found = |schema: Option<&str>, name: &str| {
            cat.resolve_table(schema, name)
                .map(|t| format!("{}.{}", t.schema, t.name))
        };
        assert_eq!(found(None, "users").as_deref(), Some("app.users"));
        assert_eq!(found(None, "USERS").as_deref(), Some("app.users"));
        assert_eq!(
            found(Some("public"), "users").as_deref(),
            Some("public.users")
        );
        assert_eq!(
            found(Some("public"), "USERS").as_deref(),
            Some("public.users")
        );
        assert_eq!(found(None, "orders").as_deref(), Some("public.Orders"));
        // An exact name anywhere on the path wins over a different case.
        assert_eq!(found(None, "items").as_deref(), Some("public.items"));
        assert_eq!(found(None, "Items").as_deref(), Some("app.ITEMS"));
        assert_eq!(found(None, "missing"), None);
        assert_eq!(found(Some("nowhere"), "users"), None);

        // The app's search path (MySQL) replaces the worker's.
        let path = ["public".to_string()];
        let cat = Catalog::new(&c, &k, Some(&path));
        assert_eq!(cat.search_path(), ["public"]);
        let t = cat.resolve_table(None, "users").unwrap();
        assert_eq!(t.schema, "public");
        // Without a search path, unqualified names resolve nowhere.
        let empty = MetaKey::new("e", None);
        let cat = Catalog::new(&c, &empty, None);
        assert!(cat.search_path().is_empty());
        assert!(cat.resolve_table(None, "users").is_none());
        assert!(cat.schemas().is_empty());
    }

    #[test]
    fn fks_to_crosses_schemas() {
        let k = MetaKey::new("c", None);
        let mut c = MetadataCache::default();
        let to_customers = fk(("sales", "orders"), ("public", "customers"));
        c.apply(&k, 0, fks("sales", vec![to_customers]));
        c.apply(
            &k,
            0,
            fks(
                "public",
                vec![
                    fk(("public", "addresses"), ("public", "customers")),
                    fk(("public", "addresses"), ("public", "countries")),
                ],
            ),
        );
        let cat = Catalog::new(&c, &k, None);
        let mut to = fk_names(cat.fks_to("public", "customers"));
        to.sort_unstable();
        assert_eq!(to, ["addresses_customers_fk", "orders_customers_fk"]);
        assert_eq!(
            fk_names(cat.fks_from("sales", "orders")),
            ["orders_customers_fk"]
        );
        assert_eq!(
            fk_names(cat.fks_from("public", "addresses")),
            ["addresses_customers_fk", "addresses_countries_fk"]
        );
        assert_eq!(fk_names(cat.fks_from("public", "customers")).len(), 0);
        assert_eq!(fk_names(cat.fks_to("public", "nobody")).len(), 0);
        assert_eq!(fk_names(cat.fks_to("nowhere", "customers")).len(), 0);

        // A new answer replaces the schema's keys in both directions.
        c.apply(&k, 0, fks("sales", Vec::new()));
        let cat = Catalog::new(&c, &k, None);
        assert_eq!(
            fk_names(cat.fks_to("public", "customers")),
            ["addresses_customers_fk"]
        );
        assert_eq!(fk_names(cat.fks_from("sales", "orders")).len(), 0);
    }

    #[test]
    fn state_loaded_after_three_answers() {
        let k = MetaKey::new("c", None);
        let mut c = MetadataCache::default();
        // Never asked: pending for the catalog, unknown for the cache.
        assert_eq!(c.schema_state(&k, "public"), None);
        assert_eq!(
            Catalog::new(&c, &k, None).state("public"),
            LoadState::Pending
        );
        c.set_schema_state(&k, "public", LoadState::Pending);
        // Any order; each answer alone leaves it pending.
        assert!(c.apply(&k, 0, columns("public", &[("t", &["a"])])));
        assert_eq!(c.schema_state(&k, "public"), Some(&LoadState::Pending));
        assert!(c.apply(&k, 0, fks("public", Vec::new())));
        assert_eq!(c.schema_state(&k, "public"), Some(&LoadState::Pending));
        assert!(c.apply(&k, 0, tables("public", &["t"])));
        assert_eq!(c.schema_state(&k, "public"), Some(&LoadState::Loaded));
        assert_eq!(
            Catalog::new(&c, &k, None).state("public"),
            LoadState::Loaded
        );
        // Other answers do not count.
        c.set_schema_state(&k, "app", LoadState::Pending);
        c.apply(&k, 0, tables("app", &["t"]));
        c.apply(
            &k,
            0,
            MetadataResponse::Schemas(vec![SchemaInfo { name: "app".into() }]),
        );
        c.apply(&k, 0, columns("other", &[("t", &["a"])]));
        assert_eq!(c.schema_state(&k, "app"), Some(&LoadState::Pending));
        // Failures and missing logins are the app's to set.
        c.set_schema_state(&k, "app", LoadState::Failed("boom".into()));
        c.set_schema_state(&k, "x", LoadState::NeedsLogin);
        let cat = Catalog::new(&c, &k, None);
        assert_eq!(cat.state("app"), LoadState::Failed("boom".into()));
        assert_eq!(cat.state("x"), LoadState::NeedsLogin);
    }

    #[test]
    fn tables_only_keys_load_with_their_tables() {
        let key = MetaKey::new("m", None);
        let mut c = MetadataCache::default();
        c.set_tables_only(&key);
        c.set_schema_state(&key, "test", LoadState::Pending);
        c.apply(
            &key,
            0,
            MetadataResponse::Tables {
                schema: "test".into(),
                tables: vec![],
            },
        );
        assert_eq!(c.schema_state(&key, "test"), Some(&LoadState::Loaded));
        let generation = c.refresh(&key);
        assert_eq!(c.schema_state(&key, "test"), Some(&LoadState::Pending));
        c.apply(
            &key,
            generation,
            MetadataResponse::Tables {
                schema: "test".into(),
                tables: vec![],
            },
        );
        assert_eq!(c.schema_state(&key, "test"), Some(&LoadState::Loaded));
        // Any other key still waits for its columns and foreign keys.
        let sql = MetaKey::new("p", None);
        c.set_schema_state(&sql, "public", LoadState::Pending);
        c.apply(
            &sql,
            0,
            MetadataResponse::Tables {
                schema: "public".into(),
                tables: vec![],
            },
        );
        assert_eq!(c.schema_state(&sql, "public"), Some(&LoadState::Pending));
        // A clear forgets the mark: the key waits for all three again.
        c.clear(&key);
        let generation = c.generation(&key);
        c.set_schema_state(&key, "test", LoadState::Pending);
        c.apply(
            &key,
            generation,
            MetadataResponse::Tables {
                schema: "test".into(),
                tables: vec![],
            },
        );
        assert_eq!(c.schema_state(&key, "test"), Some(&LoadState::Pending));
    }

    /// The column names of the search path's schemas, each with its
    /// `table.column` occurrences.
    fn grouped(c: &MetadataCache, k: &MetaKey) -> Vec<(String, Vec<String>)> {
        Catalog::new(c, k, None)
            .column_names()
            .map(|n| {
                let at = n.columns().map(|(t, c)| format!("{}.{}", t.name, c.name));
                (n.name.to_string(), at.collect())
            })
            .collect()
    }

    fn builds(c: &MetadataCache, k: &MetaKey, schema: &str) -> u32 {
        c.schema(k, schema).map_or(0, |s| s.index_builds)
    }

    #[test]
    fn column_index_built_once_per_load() {
        let k = MetaKey::new("c", None);
        let mut c = MetadataCache::default();
        c.apply(&k, 0, MetadataResponse::SearchPath(vec!["public".into()]));
        let two = [("t", &["a", "id"][..]), ("u", &["b", "id"][..])];
        let load = |c: &mut MetadataCache, g: u64, names: &[&str], cols: &[(&str, &[&str])]| {
            assert!(c.apply(&k, g, tables("public", names)));
            assert!(c.apply(&k, g, columns("public", cols)));
            assert!(c.apply(&k, g, fks("public", Vec::new())));
        };
        load(&mut c, 0, &["t", "u"], &two);
        assert_eq!(builds(&c, &k, "public"), 1);
        let ab = |a: &str, b: &[&str]| (a.to_string(), b.iter().map(|s| s.to_string()).collect());
        assert_eq!(
            grouped(&c, &k),
            [
                ab("a", &["t.a"]),
                ab("id", &["t.id", "u.id"]),
                ab("b", &["u.b"])
            ]
        );
        // Columns before tables: still once.
        let k2 = MetaKey::new("c2", None);
        c.apply(&k2, 0, MetadataResponse::SearchPath(vec!["public".into()]));
        assert!(c.apply(&k2, 0, columns("public", &two)));
        assert!(c.apply(&k2, 0, tables("public", &["t", "u"])));
        assert_eq!(builds(&c, &k2, "public"), 1);
        assert_eq!(grouped(&c, &k2), grouped(&c, &k));

        // A refresh with the same answers builds nothing.
        let g = c.refresh(&k);
        load(&mut c, g, &["t", "u"], &two);
        assert_eq!(builds(&c, &k, "public"), 1);
        // New tables only: the names follow them at once, without a
        // rebuild of the names.
        let g = c.refresh(&k);
        assert!(c.apply(&k, g, tables("public", &["u"])));
        assert_eq!(grouped(&c, &k), [ab("b", &["u.b"]), ab("id", &["u.id"])]);
        assert!(c.apply(&k, g, columns("public", &two)));
        assert_eq!(builds(&c, &k, "public"), 1);
        // New columns: one rebuild.
        let g = c.refresh(&k);
        load(
            &mut c,
            g,
            &["t", "u"],
            &[("t", &["x"][..]), ("u", &["x"][..])],
        );
        assert_eq!(builds(&c, &k, "public"), 2);
        assert_eq!(grouped(&c, &k), [ab("x", &["t.x", "u.x"])]);
        // Clearing drops the index with the data.
        c.clear(&k);
        assert!(grouped(&c, &k).is_empty());
        let g = c.generation(&k);
        load(&mut c, g, &["t"], &[("t", &["y"][..])]);
        c.apply(&k, g, MetadataResponse::SearchPath(vec!["public".into()]));
        assert_eq!(grouped(&c, &k), [ab("y", &["t.y"])]);
        c.clear_conn("c");
        assert!(grouped(&c, &k).is_empty());
    }

    #[test]
    fn catalog_columns_and_all_columns() {
        let k = MetaKey::new("c", None);
        let mut c = MetadataCache::default();
        c.apply(&k, 0, MetadataResponse::SearchPath(vec!["public".into()]));
        c.apply(
            &k,
            0,
            MetadataResponse::Schemas(vec![
                SchemaInfo {
                    name: "public".into(),
                },
                SchemaInfo { name: "app".into() },
            ]),
        );
        let mut part = table("public", "events_2024");
        part.partition_of = Some("events".into());
        c.apply(
            &k,
            0,
            MetadataResponse::Tables {
                schema: "public".into(),
                tables: vec![table("public", "users"), table("public", "events"), part],
            },
        );
        c.apply(
            &k,
            0,
            columns(
                "public",
                &[
                    ("events", &["ts"]),
                    ("events_2024", &["ts"]),
                    ("users", &["id", "name"]),
                ],
            ),
        );
        c.apply(&k, 0, tables("app", &["secrets"]));
        c.apply(&k, 0, columns("app", &[("secrets", &["key"])]));

        let cat = Catalog::new(&c, &k, None);
        assert_eq!(cat.schemas().len(), 2);
        assert_eq!(cat.tables("public").len(), 3);
        assert!(cat.tables("nowhere").is_empty());
        assert_eq!(column_names(cat.columns("public", "users")), ["id", "name"]);
        assert!(cat.columns("public", "nobody").is_empty());
        assert!(cat.columns("nowhere", "users").is_empty());
        // Tables of the search path, in table order, without partitions.
        let all: Vec<_> = cat
            .all_columns()
            .map(|(t, c)| format!("{}.{}", t.name, c.name))
            .collect();
        assert_eq!(all, ["users.id", "users.name", "events.ts"]);
        // The same, grouped by name.
        c.apply(
            &k,
            0,
            columns(
                "public",
                &[
                    ("events", &["id", "ts"]),
                    ("events_2024", &["id", "ts"]),
                    ("users", &["id", "name"]),
                ],
            ),
        );
        let cat = Catalog::new(&c, &k, None);
        let grouped: Vec<(&str, Vec<String>)> = cat
            .column_names()
            .map(|n| {
                let at = n.columns().map(|(t, c)| format!("{}.{}", t.name, c.name));
                (n.name, at.collect())
            })
            .collect();
        assert_eq!(
            grouped,
            [
                ("id", vec!["users.id".to_string(), "events.id".to_string()]),
                ("name", vec!["users.name".to_string()]),
                ("ts", vec!["events.ts".to_string()]),
            ]
        );
        assert_eq!(
            column_names(c.columns(&k, "app", "secrets").unwrap()),
            ["key"]
        );
        assert!(c.columns(&k, "app", "nobody").is_none());
    }
}
