//! The completion list: candidates for the analyzed context, filtered by
//! the typed prefix, ranked and capped, each with its insertion text.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::ops::Range;

use serde::Deserialize;

use crate::db::types::{ColumnInfo, TableInfo, TableType};
use crate::fuzzy::Matcher;
use crate::metadata::{Catalog, LoadState};
use crate::snippets::SnippetStore;
use crate::sql::Dialect;

use super::dialect::{self, quote_ident, quote_with};
use super::joins::{join_clauses, on_conditions, JoinSuggestion};
use super::{Clause, Context, ContextKind, Cte, DerivedColumn, ScopeTable, Source};

mod mongodb;

pub use mongodb::{path_end, sampled_collections};

/// Most items a [`Completion`] keeps.
pub const MAX_ITEMS: usize = 200;

/// What a completion item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ItemKind {
    /// A keyword.
    Keyword,
    /// A built-in function.
    Function,
    /// A schema.
    Schema,
    /// A table (or a CTE).
    Table,
    /// A view.
    View,
    /// A column.
    Column,
    /// An alias of a table in scope or of the `SELECT` list.
    Alias,
    /// A JOIN clause or `ON` condition from a foreign key.
    Join,
    /// A snippet.
    Snippet,
}

impl ItemKind {
    /// The letter the list shows for the kind: `k f s t v c a j +`.
    pub fn letter(self) -> char {
        match self {
            ItemKind::Keyword => 'k',
            ItemKind::Function => 'f',
            ItemKind::Schema => 's',
            ItemKind::Table => 't',
            ItemKind::View => 'v',
            ItemKind::Column => 'c',
            ItemKind::Alias => 'a',
            ItemKind::Join => 'j',
            ItemKind::Snippet => '+',
        }
    }
}

/// What accepting an item does.
///
/// A [`Insertion::Text`] replaces the bytes [`replace_range`] gives: from
/// [`Prefix::start`](super::Prefix::start) (the opening quote the user
/// typed included) to the cursor on `Enter`, or to
/// [`Prefix::word_end`](super::Prefix::word_end) (the closing quote
/// included) on `Tab` and, inside a quoted name closed after the cursor,
/// on `Enter` too. So a text that replaces a quoted prefix starts with the
/// opening quote and ends with the closing one (`"Ped|` and `"Ped|"` →
/// `"Pedido"`); see [`render_insertion`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Insertion {
    /// Replaces the prefix with `text` and puts the cursor `cursor` chars
    /// into it.
    Text {
        /// The text inserted.
        text: String,
        /// Cursor offset in chars within `text`.
        cursor: usize,
    },
    /// Expands the snippet with this prefix.
    Snippet(String),
}

/// One entry of the completion list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// What the list shows.
    pub label: String,
    /// What the item is.
    pub kind: ItemKind,
    /// Extra information shown next to the label.
    pub detail: String,
    /// What accepting the item does (see [`render_insertion`]).
    pub insertion: Insertion,
    /// Char indices of `label` matched by the prefix, ascending.
    pub positions: Vec<usize>,
    /// The name written before the label, with a dot, when it is inserted:
    /// the alias (or name) of the table of a column that another table in
    /// scope also has (`o.id`), or the schema of a table that a table of the
    /// same name earlier on the search path hides. `None` for the others.
    pub qualifier: Option<String>,
    /// Whether [`Item::qualifier`] is the statement's own text (an alias or
    /// table name as written, quotes included), inserted as it is; else it
    /// is a catalog name, quoted for the dialect.
    pub qualifier_written: bool,
    /// For an alias or table of the statement: how the statement writes
    /// it, quotes included, inserted as it is when no quote was opened.
    pub written: Option<String>,
}

/// How far the metadata the context needs has loaded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetaStatus {
    /// Loaded, or not needed.
    Ready,
    /// Still loading.
    Loading,
    /// Loading needs an explicit connection.
    NeedsLogin,
    /// Loading failed.
    Failed,
}

impl MetaStatus {
    /// The status of a schema that has loaded as far as `state`.
    pub fn of(state: &LoadState) -> MetaStatus {
        match state {
            LoadState::Loaded => MetaStatus::Ready,
            LoadState::Pending => MetaStatus::Loading,
            LoadState::Failed(_) => MetaStatus::Failed,
            LoadState::NeedsLogin => MetaStatus::NeedsLogin,
        }
    }
}

/// The case keywords are inserted in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeywordCase {
    /// The case of the typed prefix's first character.
    #[default]
    Preserve,
    /// Always uppercase.
    Upper,
    /// Always lowercase.
    Lower,
}

/// Everything [`complete`] reads.
#[derive(Clone, Copy)]
pub struct Request<'a> {
    /// The analyzed context at the cursor.
    pub context: &'a Context,
    /// The metadata of the tab's connection, if it has one.
    pub catalog: Option<&'a Catalog<'a>>,
    /// The snippets in use.
    pub snippets: &'a SnippetStore,
    /// The tab's dialect.
    pub dialect: Dialect,
    /// The case keywords are inserted in.
    pub keyword_case: KeywordCase,
    /// Whether the user asked for the list (`Ctrl+Space`): the columns of
    /// every table, offered when no table is in scope, then need 1 typed
    /// char instead of 2.
    pub manual: bool,
}

/// The ranked completion list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    /// The items, best first, at most [`MAX_ITEMS`].
    pub items: Vec<Item>,
    /// How far the metadata the context needs has loaded.
    pub status: MetaStatus,
}

/// The completion list for the context of `req`.
///
/// What is offered depends on the context's kind:
///
/// - [`ContextKind::Keyword`]: snippets and keywords;
/// - [`ContextKind::TableName`]: after `JOIN`, the JOIN clauses of the
///   foreign keys; the statement's CTEs; the tables and views of the search
///   path (partitions left out), or of the schema typed as qualifier; the
///   schemas;
/// - [`ContextKind::ColumnOf`]: the columns of the qualifying alias, table
///   or CTE, or the tables of the qualifying schema;
/// - [`ContextKind::Expression`]: right after `ON`, the conditions of the
///   foreign keys; the aliases and columns of the tables in scope and the
///   `SELECT` list's aliases; snippets (only in a [`Clause::Other`]
///   expression); functions; keywords; with no table in scope, the columns
///   of every table of the search path once the prefix has 2 chars (1 when
///   [`Request::manual`]);
/// - [`ContextKind::InsertColumns`]: the columns of the target table.
///
/// In a `SELECT` of a MongoDB script ([`Dialect::Mongodb`]) the collections take the place of
/// the tables, whole paths of fields that of the columns, and there are no JOIN clauses,
/// schemas nor snippets: only what its reader takes.
///
/// Inside an opened quote only names are offered. The candidates that
/// fuzzy-match the prefix are ordered by band (JOIN → scope → search path
/// tables → snippets → functions → keywords → the rest), then exact prefix
/// (without case) before fuzzy matches, then the matcher's score, then the
/// shorter label, then alphabetically; with an empty prefix, by band and
/// alphabetically. JOIN items keep the order of [`super::joins`]. The
/// columns of every table match by word-start prefix instead, without
/// fuzzy matching: the folded prefix (see [`crate::fuzzy::fold`]) must
/// start the folded name or one of its words (split at `_`, a space or a
/// camelCase hump, see [`crate::fuzzy::word_prefix`]); they rank the whole
/// name's prefix first, then the shorter, then alphabetically. At most
/// [`MAX_ITEMS`] are kept.
pub fn complete(req: &Request) -> Completion {
    let ctx = req.context;
    let mongodb = req.dialect == Dialect::Mongodb;
    let status = req.catalog.map_or(MetaStatus::Ready, |cat| match mongodb {
        true => mongodb::status(ctx, cat),
        false => status(ctx, cat),
    });
    let joins = match (req.catalog, &ctx.kind) {
        _ if mongodb || ctx.prefix.quote.is_some() => Vec::new(),
        (Some(cat), ContextKind::TableName { after_join, .. }) if *after_join => {
            join_clauses(ctx, cat, req.dialect)
        }
        (Some(cat), ContextKind::Expression { after_on, .. }) if *after_on => {
            on_conditions(ctx, cat, req.dialect)
        }
        _ => Vec::new(),
    };
    let fields = match mongodb {
        true => mongodb::fields(ctx, req.catalog),
        false => Vec::new(),
    };
    let mut found = Found::new(&ctx.prefix.text);
    match mongodb {
        true => mongodb::gather(req, &fields, &mut found),
        false => gather(req, &joins, &mut found),
    }
    let Found {
        mut matcher,
        folded,
        cands,
        ..
    } = found;
    let ranked = rank(cands, ctx.prefix.text.is_empty());
    let items = ranked
        .into_iter()
        .map(|c| item(c, req, &mut matcher, &folded))
        .collect();
    Completion { items, status }
}

/// What accepting `item` inserts in context `ctx`, for dialect `d`, with
/// keywords in `case`. [`complete`] fills [`Item::insertion`] with it.
///
/// The editor replaces the bytes [`replace_range`] gives with the text:
/// from [`Prefix::start`](super::Prefix::start) (which includes the opening
/// quote the user typed, if any) to the cursor on `Enter`, or to
/// [`Prefix::word_end`](super::Prefix::word_end) (which includes the
/// closing quote, if any) on `Tab` and, inside a quoted name closed after
/// the cursor ([`Prefix::closed`](super::Prefix::closed)), on `Enter` too.
/// So:
///
/// - names (schemas, tables, views, columns, aliases) are spelled with
///   [`quote_ident`] for `d`, after their [`Item::qualifier`] and a dot when
///   they have one (`o.id`, `"Pedido".id`); an alias or table of the
///   statement, and a qualifier that is one, are written as the statement
///   writes them ([`Item::written`], [`Item::qualifier_written`]: `O.id`
///   after `FROM orders O`); when the user opened a quote
///   ([`Prefix::quote`](super::Prefix::quote)), the name is between that
///   quote, doubled inside, still after its qualifier (`"Ped|` →
///   `"Pedido"`, `"i|` → `o."id"`): the replaced bytes start at the quote;
/// - for [`Dialect::Mongodb`], a name is a path, and only the parts that need quotes have
///   them (`endereco."rua nova"`); the first one has the quote the user opened;
/// - functions are `name()` with the cursor between the parentheses;
/// - keywords follow `case`: with [`KeywordCase::Preserve`], uppercase
///   unless the prefix starts with a lowercase letter;
/// - snippets give [`Insertion::Snippet`] with their prefix;
/// - JOIN items keep the insertion they were built with (the clause or
///   condition already spelled for the dialect).
///
/// In a [`Insertion::Text`] the cursor ends after the text, except for
/// functions.
pub fn render_insertion(item: &Item, ctx: &Context, d: Dialect, case: KeywordCase) -> Insertion {
    let text = match item.kind {
        ItemKind::Snippet => return Insertion::Snippet(item.label.clone()),
        ItemKind::Join => return item.insertion.clone(),
        ItemKind::Function => {
            return Insertion::Text {
                text: format!("{}()", item.label),
                cursor: item.label.chars().count() + 1,
            };
        }
        ItemKind::Keyword => {
            let upper = match case {
                KeywordCase::Upper => true,
                KeywordCase::Lower => false,
                KeywordCase::Preserve => !ctx.prefix.text.starts_with(char::is_lowercase),
            };
            if upper {
                item.label.to_uppercase()
            } else {
                item.label.to_lowercase()
            }
        }
        ItemKind::Schema
        | ItemKind::Table
        | ItemKind::View
        | ItemKind::Column
        | ItemKind::Alias => {
            let name = match (ctx.prefix.quote, &item.written) {
                (open, _) if d == Dialect::Mongodb => {
                    let after_dot = item.qualifier.is_some() || !ctx.prefix.qualifier.is_empty();
                    Cow::Owned(mongodb::written(&item.label, item.kind, open, after_dot))
                }
                (Some(q), _) => Cow::Owned(quote_with(&item.label, q)),
                (None, Some(w)) => Cow::Borrowed(w.as_str()),
                (None, None) => quote_ident(&item.label, d),
            };
            match &item.qualifier {
                Some(qualifier) if item.qualifier_written => format!("{qualifier}.{name}"),
                Some(qualifier) => format!("{}.{name}", quote_ident(qualifier, d)),
                None => name.into_owned(),
            }
        }
    };
    let cursor = text.chars().count();
    Insertion::Text { text, cursor }
}

/// The bytes of the statement that accepting an item replaces with its
/// [`Insertion::Text`], `tab` for `Tab` and else for `Enter`, where `p` is
/// the context's [`Prefix`](super::Prefix):
///
/// - from [`p.start`](super::Prefix::start), which includes the opening
///   quote the user typed, if any;
/// - on `Tab`, to [`p.word_end`](super::Prefix::word_end): through the rest
///   of the name after the cursor and its closing quote, if any;
/// - on `Enter`, to the cursor, except inside a quoted name closed after the
///   cursor ([`p.closed`](super::Prefix::closed)), where it is `word_end` too:
///   the text brings its own closing quote, so `"Ped|"` and `"Ped|ido"`
///   both give `"Pedido"`.
pub fn replace_range(ctx: &Context, tab: bool) -> Range<usize> {
    let p = &ctx.prefix;
    if tab || p.closed {
        return p.start..p.word_end;
    }
    // The cursor: the prefix is the source up to it, unquoted, or after the
    // opening quote with each quote inside doubled.
    let typed = match p.quote {
        None => p.text.len(),
        Some(q) => q.len_utf8() + p.text.len() + p.text.matches(q).count() * q.len_utf8(),
    };
    p.start..p.start + typed
}

/// How the metadata of the schemas `ctx` needs has loaded: those of its
/// qualifier or, for names that resolve through the search path, those of
/// the search path and of the schema-qualified tables in scope. Keywords
/// need none. The worst state wins: a login needed, then a failure, then
/// loading.
fn status(ctx: &Context, cat: &Catalog) -> MetaStatus {
    let mut schemas: Vec<&str> = Vec::new();
    match &ctx.kind {
        ContextKind::None | ContextKind::Keyword { .. } => return MetaStatus::Ready,
        ContextKind::TableName {
            schema: Some(s), ..
        } => schemas.push(s),
        ContextKind::ColumnOf { qualifier } if qualifier.len() >= 2 => {
            schemas.push(&qualifier[qualifier.len() - 2]);
        }
        ContextKind::ColumnOf { qualifier } => {
            schemas.extend(cat.search_path().iter().map(String::as_str));
            if let [name] = qualifier.as_slice() {
                if cat.schemas().iter().any(|s| s.name == *name) {
                    schemas.push(name);
                }
                // The schema of the scope table it cites (`b.` of
                // `billing.invoices b`).
                if let Some(Source::Table(r)) = scope_table(ctx, name).map(|t| &t.source) {
                    schemas.extend(r.schema.as_deref());
                }
            }
        }
        ContextKind::InsertColumns { table } => match &table.schema {
            Some(s) => schemas.push(s),
            None => schemas.extend(cat.search_path().iter().map(String::as_str)),
        },
        _ => {
            schemas.extend(cat.search_path().iter().map(String::as_str));
            schemas.extend(ctx.scope.tables.iter().filter_map(|t| match &t.source {
                Source::Table(r) => r.schema.as_deref(),
                Source::Cte(_) | Source::Subquery(_) => None,
            }));
        }
    }
    let mut status = MetaStatus::Ready;
    // A schema the catalog does not list (once it lists them) never loads.
    let known = |s: &str| {
        !cat.schemas_listed()
            || cat.search_path().iter().any(|p| p == s)
            || cat.schemas().iter().any(|x| x.name == s)
    };
    for s in schemas.into_iter().filter(|s| known(s)) {
        let this = MetaStatus::of(&cat.state(s));
        if severity(this) > severity(status) {
            status = this;
        }
    }
    status
}

/// How much a status says something is missing, for [`status`].
fn severity(s: MetaStatus) -> u8 {
    match s {
        MetaStatus::Ready => 0,
        MetaStatus::Loading => 1,
        MetaStatus::Failed => 2,
        MetaStatus::NeedsLogin => 3,
    }
}

/// The ranking bands, best first (design §6.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Band {
    /// JOIN clauses and `ON` conditions.
    Join,
    /// Aliases, columns and CTEs of the statement.
    Scope,
    /// Tables and views of the search path.
    Tables,
    Snippets,
    Functions,
    Keywords,
    /// Schemas and columns of tables not in scope.
    Rest,
}

/// The detail of a candidate, made into a string only for kept items.
#[derive(Clone, Copy)]
enum Detail<'s> {
    None,
    Text(&'s str),
    /// `type · table`.
    Column {
        type_name: &'s str,
        table: &'s str,
    },
}

/// The qualifier of a candidate, decided only for kept items.
#[derive(Clone, Copy)]
enum Qualify<'s> {
    No,
    /// Always this name.
    By(&'s str),
    /// A reference of the statement, written as it is there.
    Written(&'s str),
    /// The table's schema when an earlier schema of the search path has a
    /// table of the same name.
    IfShadowed(&'s TableInfo),
}

/// The text a candidate carries for its insertion.
#[derive(Clone, Copy)]
enum Text<'s> {
    /// What a JOIN item inserts.
    Join(&'s str),
    /// How the statement writes an alias or table it cites.
    Written(&'s str),
}

/// A candidate that matched the prefix: borrowed, cheap to make by the
/// thousand.
struct Cand<'s> {
    band: Band,
    kind: ItemKind,
    label: &'s str,
    detail: Detail<'s>,
    qualify: Qualify<'s>,
    /// The text a JOIN item inserts, or how the statement writes a
    /// reference.
    text: Option<Text<'s>>,
    /// Order of arrival, the last tie-break.
    seq: usize,
    /// A prefix of the label without case or, for [`Cand::word`], of the
    /// whole folded label.
    exact: bool,
    /// The matcher's score; 0 for [`Cand::word`].
    score: u32,
    len: usize,
    /// Matched by word-start prefix ([`Found::add_by_word`]), not fuzzy.
    word: bool,
}

/// The candidates that match the prefix, as they are found.
struct Found<'s> {
    matcher: Matcher,
    /// The prefix, lowercased, for the exact-prefix test.
    prefix: Vec<char>,
    /// The prefix [`fold`](crate::fuzzy::fold)ed, for word-start matches.
    folded: String,
    prefix_len: usize,
    cands: Vec<Cand<'s>>,
}

impl<'s> Found<'s> {
    fn new(prefix: &str) -> Self {
        let lower: Vec<char> = prefix.chars().flat_map(char::to_lowercase).collect();
        Found {
            matcher: Matcher::new(prefix),
            prefix_len: prefix.chars().count(),
            prefix: lower,
            folded: crate::fuzzy::fold(prefix),
            cands: Vec::new(),
        }
    }

    /// Keeps `label` if it matches the prefix.
    fn add(&mut self, band: Band, kind: ItemKind, label: &'s str, detail: Detail<'s>) {
        self.add_full(band, kind, label, detail, Qualify::No, None);
    }

    /// One candidate per detail of `details` (at most [`MAX_ITEMS`]) for a
    /// label that the prefix starts by word, `whole` when it starts the
    /// whole label: no fuzzy match, ranked by `whole`, length and name.
    fn add_by_word(
        &mut self,
        band: Band,
        kind: ItemKind,
        label: &'s str,
        whole: bool,
        details: impl Iterator<Item = Detail<'s>>,
    ) {
        let len = label.chars().count();
        for detail in details.take(MAX_ITEMS) {
            self.cands.push(Cand {
                band,
                kind,
                label,
                detail,
                qualify: Qualify::No,
                text: None,
                seq: self.cands.len(),
                exact: whole,
                score: 0,
                len,
                word: true,
            });
        }
    }

    fn add_full(
        &mut self,
        band: Band,
        kind: ItemKind,
        label: &'s str,
        detail: Detail<'s>,
        qualify: Qualify<'s>,
        text: Option<Text<'s>>,
    ) {
        let Some(score) = self.matcher.score(label) else {
            return;
        };
        let mut chars = label.chars().flat_map(char::to_lowercase);
        let exact = self.prefix.iter().all(|p| chars.next() == Some(*p));
        self.cands.push(Cand {
            band,
            kind,
            label,
            detail,
            qualify,
            text,
            seq: self.cands.len(),
            exact,
            score,
            len: label.chars().count(),
            word: false,
        });
    }

    /// A table or view, in `band`, qualified when shadowed.
    fn table(&mut self, band: Band, t: &'s TableInfo, qualify: Qualify<'s>) {
        let kind = match t.kind {
            TableType::Table => ItemKind::Table,
            TableType::View => ItemKind::View,
        };
        self.add_full(band, kind, &t.name, Detail::Text(&t.schema), qualify, None);
    }

    /// The columns, unqualified, in the scope band.
    fn columns(&mut self, cols: Columns<'s>) {
        for (name, detail) in cols.each() {
            self.add(Band::Scope, ItemKind::Column, name, detail);
        }
    }
}

/// Finds the candidates of `req`'s context (see [`complete`]).
fn gather<'s>(req: &Request<'s>, joins: &'s [JoinSuggestion], f: &mut Found<'s>) {
    let ctx: &'s Context = req.context;
    let cat = req.catalog;
    let names_only = ctx.prefix.quote.is_some();
    for j in joins {
        f.add_full(
            Band::Join,
            ItemKind::Join,
            &j.label,
            Detail::Text(&j.detail),
            Qualify::No,
            Some(Text::Join(&j.text)),
        );
    }
    match &ctx.kind {
        ContextKind::None => {}
        ContextKind::Keyword { .. } => {
            if !names_only {
                snippets(req, f);
                keywords(req.dialect, f);
            }
        }
        ContextKind::TableName {
            schema: Some(s), ..
        } => {
            if let Some(cat) = cat {
                schema_tables(cat, s, Band::Tables, f);
            }
        }
        ContextKind::TableName { schema: None, .. } => {
            for cte in &ctx.scope.ctes {
                f.add(Band::Scope, ItemKind::Table, &cte.name, Detail::Text(CTE));
            }
            if let Some(cat) = cat {
                for s in cat.search_path() {
                    for t in cat.tables(s).iter().filter(|t| t.partition_of.is_none()) {
                        f.table(Band::Tables, t, Qualify::IfShadowed(t));
                    }
                }
                schemas(cat, f);
            }
        }
        ContextKind::ColumnOf { qualifier } => column_of(ctx, cat, qualifier, f),
        ContextKind::Expression { clause, .. } => {
            in_scope(ctx, cat, f);
            if !names_only {
                if *clause == Clause::Other {
                    snippets(req, f);
                }
                for (name, args) in dialect::functions(req.dialect) {
                    f.add(
                        Band::Functions,
                        ItemKind::Function,
                        name,
                        Detail::Text(args),
                    );
                }
                keywords(req.dialect, f);
            }
            let min = if req.manual {
                1
            } else {
                ALL_COLUMNS_MIN_PREFIX
            };
            if let Some(cat) = cat.filter(|_| ctx.scope.tables.is_empty() && f.prefix_len >= min) {
                let folded = std::mem::take(&mut f.folded);
                for (name, whole) in cat.column_names_by_word(&folded) {
                    let details = name.columns().map(|(t, c)| Detail::Column {
                        type_name: &c.type_name,
                        table: &t.name,
                    });
                    f.add_by_word(Band::Rest, ItemKind::Column, name.name, whole, details);
                }
                f.folded = folded;
            }
        }
        ContextKind::InsertColumns { table } => {
            if let Some(cat) = cat {
                if let Some(t) = cat.resolve_table(table.schema.as_deref(), &table.name) {
                    f.columns(Columns::of_table(cat, t));
                }
            }
        }
    }
}

/// The detail of a CTE.
const CTE: &str = "cte";

/// Columns of every table need this many typed chars when no table is in
/// scope, unless the list was asked for.
const ALL_COLUMNS_MIN_PREFIX: usize = 2;

fn snippets<'s>(req: &Request<'s>, f: &mut Found<'s>) {
    for s in req.snippets.for_dialect(req.dialect) {
        f.add(
            Band::Snippets,
            ItemKind::Snippet,
            &s.prefix,
            Detail::Text(&s.description),
        );
    }
}

fn keywords(d: Dialect, f: &mut Found<'_>) {
    for k in dialect::keywords(d) {
        f.add(Band::Keywords, ItemKind::Keyword, k, Detail::None);
    }
}

/// The tables and views of `schema` (not its partitions).
fn schema_tables<'s>(cat: &Catalog<'s>, schema: &str, band: Band, f: &mut Found<'s>) {
    for t in cat
        .tables(schema)
        .iter()
        .filter(|t| t.partition_of.is_none())
    {
        f.table(band, t, Qualify::No);
    }
}

/// Every schema of the catalog and of its search path, once.
fn schemas<'s>(cat: &Catalog<'s>, f: &mut Found<'s>) {
    let mut seen = HashSet::new();
    let names = cat.schemas().iter().map(|s| s.name.as_str());
    for name in names.chain(cat.search_path().iter().map(String::as_str)) {
        if seen.insert(name) {
            f.add(Band::Rest, ItemKind::Schema, name, Detail::None);
        }
    }
}

/// The name a scope table is cited by: its alias or, without one, its name
/// (empty for a subquery without alias).
fn reference(t: &ScopeTable) -> &str {
    t.alias.as_deref().unwrap_or(match &t.source {
        Source::Table(r) => &r.name,
        Source::Cte(name) => name,
        Source::Subquery(_) => "",
    })
}

/// The scope table aliased (or named) `name`, innermost level first: the
/// scope is sorted by level.
fn scope_table<'s>(ctx: &'s Context, name: &str) -> Option<&'s ScopeTable> {
    ctx.scope
        .tables
        .iter()
        .find(|t| reference(t).eq_ignore_ascii_case(name))
}

/// The scope's CTE called `name`.
fn cte<'s>(ctx: &'s Context, name: &str) -> Option<&'s Cte> {
    ctx.scope
        .ctes
        .iter()
        .find(|c| c.name.eq_ignore_ascii_case(name))
}

/// The columns of a table, CTE or subquery.
#[derive(Clone, Copy)]
enum Columns<'s> {
    /// A catalog table's.
    Catalog(&'s TableInfo, &'s [ColumnInfo]),
    /// Derived columns of the CTE or subquery called so (`*` is skipped).
    Derived(&'s [DerivedColumn], &'s str),
}

impl<'s> Columns<'s> {
    /// The columns of what the scope table `t` refers to, if known.
    fn of(t: &'s ScopeTable, ctx: &'s Context, cat: Option<&Catalog<'s>>) -> Option<Self> {
        match &t.source {
            Source::Table(r) => {
                let cat = cat?;
                let info = cat.resolve_table(r.schema.as_deref(), &r.name)?;
                Some(Columns::of_table(cat, info))
            }
            Source::Cte(name) => cte(ctx, name).map(Columns::of_cte),
            Source::Subquery(cols) => Some(Columns::Derived(cols, reference(t))),
        }
    }

    fn of_table(cat: &Catalog<'s>, t: &'s TableInfo) -> Self {
        Columns::Catalog(t, cat.columns(&t.schema, &t.name))
    }

    fn of_cte(c: &'s Cte) -> Self {
        Columns::Derived(&c.columns, &c.name)
    }

    /// Each column's name and detail.
    fn each(self) -> impl Iterator<Item = (&'s str, Detail<'s>)> {
        let (catalog, derived) = match self {
            Columns::Catalog(t, cols) => (Some((t, cols)), None),
            Columns::Derived(cols, of) => (None, Some((cols, of))),
        };
        let catalog = catalog.into_iter().flat_map(|(t, cols)| {
            cols.iter().map(move |c| {
                let detail = Detail::Column {
                    type_name: &c.type_name,
                    table: &t.name,
                };
                (c.name.as_str(), detail)
            })
        });
        let derived = derived.into_iter().flat_map(|(cols, of)| {
            cols.iter().filter_map(move |c| match c {
                DerivedColumn::Named(n) => Some((n.as_str(), Detail::Text(of))),
                DerivedColumn::Star(_) => None,
            })
        });
        catalog.chain(derived)
    }
}

/// The aliases and columns of the tables in scope and the `SELECT` list's
/// aliases. A column that another table of the same or an inner level also
/// has is qualified by its table's alias (or name).
fn in_scope<'s>(ctx: &'s Context, cat: Option<&Catalog<'s>>, f: &mut Found<'s>) {
    let tables = &ctx.scope.tables;
    let columns: Vec<Option<Columns<'s>>> =
        tables.iter().map(|t| Columns::of(t, ctx, cat)).collect();
    // Each column name of the tables in scope -> (position, level) of the
    // tables that have it, once per table: built once, not per column.
    let mut levels: HashMap<&str, Vec<(usize, usize)>> = HashMap::new();
    for (i, (t, cols)) in tables.iter().zip(&columns).enumerate() {
        for (col, _) in cols.iter().flat_map(|c| c.each()) {
            let of = levels.entry(col).or_default();
            // A name twice in one table counts once (the tables arrive in
            // order, so the table's own entry is the last).
            if of.last().is_none_or(|&(j, _)| j != i) {
                of.push((i, t.level));
            }
        }
    }
    for (i, t) in tables.iter().enumerate() {
        let name = reference(t);
        // The reference as the statement writes it.
        let written = (!t.written.is_empty()).then_some(t.written.as_str());
        let as_written = written.map(Text::Written);
        match (&t.alias, &t.source) {
            (Some(alias), source) => {
                let of = match source {
                    Source::Table(r) => r.name.as_str(),
                    Source::Cte(name) => name,
                    Source::Subquery(_) => "",
                };
                let detail = Detail::Text(of);
                f.add_full(
                    Band::Scope,
                    ItemKind::Alias,
                    alias,
                    detail,
                    Qualify::No,
                    as_written,
                );
            }
            (None, Source::Table(r)) => {
                let detail = Detail::Text(r.schema.as_deref().unwrap_or_default());
                f.add_full(
                    Band::Scope,
                    ItemKind::Table,
                    &r.name,
                    detail,
                    Qualify::No,
                    as_written,
                );
            }
            (None, Source::Cte(cte_name)) => {
                let detail = Detail::Text(CTE);
                f.add_full(
                    Band::Scope,
                    ItemKind::Table,
                    cte_name,
                    detail,
                    Qualify::No,
                    as_written,
                );
            }
            (None, Source::Subquery(_)) => {}
        }
        let Some(own) = columns[i] else { continue };
        // Another table of this level, or of an inner one (which hides
        // it), with the same column: the table's own entry is one of them.
        let shared = |col: &str| {
            levels
                .get(col)
                .is_some_and(|of| of.iter().filter(|&&(_, l)| l <= t.level).nth(1).is_some())
        };
        for (col, detail) in own.each() {
            let qualify = match written {
                _ if name.is_empty() || !shared(col) => Qualify::No,
                Some(w) => Qualify::Written(w),
                None => Qualify::By(name),
            };
            f.add_full(Band::Scope, ItemKind::Column, col, detail, qualify, None);
        }
    }
    for a in &ctx.scope.select_aliases {
        f.add(Band::Scope, ItemKind::Alias, a, Detail::None);
    }
}

/// After `q.`: the columns of the scope table aliased (or named) `q`, of
/// the CTE `q`, or of the catalog's table `q`; else the tables of schema
/// `q`. After `s.t.`: the columns of table `t` of schema `s`.
fn column_of<'s>(
    ctx: &'s Context,
    cat: Option<&Catalog<'s>>,
    qualifier: &'s [String],
    f: &mut Found<'s>,
) {
    match qualifier {
        [] => {}
        [q] => {
            if let Some(t) = scope_table(ctx, q) {
                if let Some(cols) = Columns::of(t, ctx, cat) {
                    f.columns(cols);
                }
            } else if let Some(c) = cte(ctx, q) {
                f.columns(Columns::of_cte(c));
            } else if let Some(cat) = cat {
                match cat.resolve_table(None, q) {
                    Some(t) => f.columns(Columns::of_table(cat, t)),
                    None => schema_tables(cat, q, Band::Tables, f),
                }
            }
        }
        [.., schema, table] => {
            if let Some(cat) = cat {
                if let Some(t) = cat.resolve_table(Some(schema), table) {
                    f.columns(Columns::of_table(cat, t));
                }
            }
        }
    }
}

/// The best [`MAX_ITEMS`] of `cands`, in order (see [`complete`]).
fn rank(mut cands: Vec<Cand<'_>>, empty_prefix: bool) -> Vec<Cand<'_>> {
    let order = |a: &Cand, b: &Cand| {
        let tie = || {
            if a.band == Band::Join {
                Ordering::Equal
            } else if empty_prefix {
                alphabetical(a.label, b.label)
            } else {
                a.len
                    .cmp(&b.len)
                    .then_with(|| alphabetical(a.label, b.label))
            }
        };
        a.band
            .cmp(&b.band)
            .then(b.exact.cmp(&a.exact))
            .then(b.score.cmp(&a.score))
            .then_with(tie)
            .then(a.seq.cmp(&b.seq))
    };
    if cands.len() > MAX_ITEMS {
        cands.select_nth_unstable_by(MAX_ITEMS - 1, order);
        cands.truncate(MAX_ITEMS);
    }
    cands.sort_unstable_by(order);
    cands
}

/// Alphabetical order without case, then with it (the MongoDB shell's
/// autocomplete ranks with it too).
pub(crate) fn alphabetical(a: &str, b: &str) -> Ordering {
    // Many labels repeat (the same column in many tables) and most are
    // ASCII: both are cheap to compare.
    if a == b {
        return Ordering::Equal;
    }
    let folded = if a.is_ascii() && b.is_ascii() {
        let (a, b) = (a.as_bytes().iter(), b.as_bytes().iter());
        a.map(u8::to_ascii_lowercase)
            .cmp(b.map(u8::to_ascii_lowercase))
    } else {
        let (a, b) = (a.chars(), b.chars());
        a.flat_map(char::to_lowercase)
            .cmp(b.flat_map(char::to_lowercase))
    };
    folded.then_with(|| a.cmp(b))
}

/// The item of a kept candidate, with its match positions and insertion.
fn item(c: Cand<'_>, req: &Request, matcher: &mut Matcher, folded: &str) -> Item {
    let positions = if c.word {
        crate::fuzzy::word_prefix(folded, c.label).map(|(_, p)| p)
    } else {
        matcher.positions(c.label).map(|(_, p)| p)
    }
    .unwrap_or_default();
    let detail = match c.detail {
        Detail::None => String::new(),
        Detail::Text(t) => t.to_string(),
        Detail::Column { type_name, table } => format!("{type_name} · {table}"),
    };
    let qualifier = match c.qualify {
        Qualify::No => None,
        Qualify::By(name) | Qualify::Written(name) => Some(name.to_string()),
        Qualify::IfShadowed(t) => req
            .catalog
            .and_then(|cat| cat.resolve_table(None, &t.name))
            .is_some_and(|r| r.schema != t.schema || r.name != t.name)
            .then(|| t.schema.clone()),
    };
    let (text, written) = match c.text {
        Some(Text::Join(t)) => (Some(t), None),
        Some(Text::Written(w)) => (None, Some(w.to_string())),
        None => (None, None),
    };
    let mut item = Item {
        label: c.label.to_string(),
        kind: c.kind,
        detail,
        insertion: Insertion::Text {
            text: String::new(),
            cursor: 0,
        },
        positions,
        qualifier,
        qualifier_written: matches!(c.qualify, Qualify::Written(_)),
        written,
    };
    item.insertion = match text {
        Some(text) => Insertion::Text {
            text: text.to_string(),
            cursor: text.chars().count(),
        },
        None => render_insertion(&item, req.context, req.dialect, req.keyword_case),
    };
    item
}

#[cfg(test)]
mod mongodb_tests;
#[cfg(test)]
mod tests;
