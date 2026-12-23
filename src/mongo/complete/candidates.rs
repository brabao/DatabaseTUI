//! The completion list: candidates for the analyzed context, filtered by the typed prefix,
//! ranked and capped, each with its insertion text.

use std::borrow::Cow;
use std::collections::HashSet;
use std::ops::Range;

use crate::db::types::{ColumnInfo, TableType};
use crate::fuzzy::Matcher;
use crate::metadata::Catalog;
use crate::mongo::{methods, operators};
use crate::sql::complete::{
    alphabetical, Completion, Insertion, Item, ItemKind, MetaStatus, MAX_ITEMS,
};

use super::context::{cursor_methods, CollRef, Context, Place, Want, OWN_KEYS};

/// The most places of the list that fields leave to the operators after them.
const WORDS_KEPT: usize = 40;

/// What `show` takes.
const SHOW: &[&str] = &["collections", "databases", "dbs", "tables"];

/// Everything [`complete`] reads.
#[derive(Clone, Copy)]
pub struct Request<'a> {
    /// The analyzed context at the cursor.
    pub context: &'a Context,
    /// The tab's metadata, if it has a connection.
    pub catalog: Option<&'a Catalog<'a>>,
    /// The database `db` points at in the tab.
    pub database: &'a str,
    /// `Ctrl+Space`: globals need no typed character.
    pub manual: bool,
}

/// The ranked list, with the state of the metadata it needs.
///
/// What is offered depends on [`Context::want`], in bands:
///
/// - [`Want::Global`]: `db`, then `use` and `show` (at the start of the statement), then
///   the shell's functions; only names the prefix starts, with case, and only with a
///   typed character unless [`Request::manual`];
/// - [`Want::Database`]: the collections and views of the database (the one
///   `getSiblingDB` names, else [`Request::database`]), then the database methods;
/// - [`Want::Collection`] and [`Want::Cursor`]: the methods of the collection or cursor;
/// - [`Want::UseDatabase`]: the databases; [`Want::Show`]: what `show` takes;
/// - [`Want::Argument`]: the fields, then the operators, stages or keys of its [`Place`]
///   (only those once a `$` is typed), or the collections. The fields are the ones the
///   statement names ([`Context::extra_fields`]) and those of [`Context::collection`] the
///   catalog has, with their type; until it has them, the rest is offered.
///
/// Except for globals, the candidates are the ones that fuzzy-match the prefix. Within a
/// band, with an empty prefix, they are in alphabetical order; with one, the exact prefix
/// (without case) first, then the matcher's score, the shorter and the alphabetical order.
/// At most [`MAX_ITEMS`] are kept; in the arguments of a call with nothing typed, the fields
/// leave room among them for the operators, at most 40. Methods and functions insert `name()`
/// with the cursor between the parentheses; a collection whose name is not valid after `db.`
/// inserts `getCollection("name")`; the rest insert their name. As a key, a field that is not
/// an identifier is quoted, and the marks of an array of documents go (`itens[].sku` inserts
/// `"itens.sku"`). Inside a string ([`Context::quoted`]) the name is escaped for its quote,
/// which is written after it unless it is already there.
///
/// The status follows the catalog's state of the database listed for [`Want::Database`] and
/// [`Place::CollectionName`]; for [`Context::collection`] that of the sample of its fields, or
/// of its database's list while none was asked for. It is [`MetaStatus::Loading`] until the
/// databases are listed for [`Want::UseDatabase`], and [`MetaStatus::Ready`] for the rest.
pub fn complete(req: &Request) -> Completion {
    let ctx = req.context;
    let mut found = Found::new(ctx);
    let mut status = MetaStatus::Ready;
    match &ctx.want {
        Want::None => {}
        Want::Global { statement_start } => {
            if !ctx.prefix.is_empty() || req.manual {
                found.by_prefix = true;
                found.add(0, ItemKind::Keyword, "db");
                if *statement_start {
                    found.add(1, ItemKind::Keyword, "use");
                    found.add(1, ItemKind::Keyword, "show");
                }
                found.all(2, ItemKind::Function, methods::GLOBALS);
            }
        }
        Want::Database { .. } => {
            let database = ctx.named_database().unwrap_or(req.database);
            status = found.collections(req.catalog, database);
            found.all(1, ItemKind::Function, methods::DATABASE);
        }
        Want::Collection => found.all(0, ItemKind::Function, methods::COLLECTION),
        Want::Cursor { aggregate } => found.all(0, ItemKind::Function, cursor_methods(*aggregate)),
        Want::UseDatabase => {
            if let Some(cat) = req.catalog {
                if !cat.schemas_listed() {
                    status = MetaStatus::Loading;
                }
                for s in cat.schemas() {
                    found.add(0, ItemKind::Schema, &s.name);
                }
            }
        }
        Want::Show => found.all(0, ItemKind::Keyword, SHOW),
        Want::Argument { coll, place } => {
            let database = coll.database.as_deref().unwrap_or(req.database);
            if *place == Place::CollectionName {
                status = found.collections(req.catalog, database);
            }
            if ctx.takes_fields() {
                let (fields, state) = source_fields(req, database, ctx.collection());
                status = state;
                found.fields(fields);
            }
            found.all(1, ItemKind::Keyword, words(place));
        }
    }
    Completion {
        items: found.ranked(),
        status,
    }
}

/// The sampled fields the catalog has of `coll`, in `database`, and how far they loaded: the
/// state of the sample or, before one is asked for, of the list of collections (only one in it
/// is sampled). No fields, and [`MetaStatus::Ready`], when the position asks for those of no
/// collection.
fn source_fields<'a>(
    req: &Request<'a>,
    database: &str,
    coll: Option<&CollRef>,
) -> (&'a [ColumnInfo], MetaStatus) {
    let (Some(coll), Some(cat)) = (coll, req.catalog) else {
        return (&[], MetaStatus::Ready);
    };
    let fields = cat.fields(database, &coll.name).unwrap_or_default();
    let status = match cat.fields_state(database, &coll.name) {
        Some(state) => MetaStatus::of(state),
        None => MetaStatus::of(&cat.state(database)),
    };
    (fields, status)
}

/// The operators, stages or keys that `place` takes.
fn words(place: &Place) -> &'static [&'static str] {
    match place {
        Place::Filter => operators::QUERY_TOP,
        Place::FilterValue => operators::QUERY,
        Place::UpdateTop => operators::UPDATE,
        Place::Modifiers(operator) => operators::modifiers(operator),
        Place::Stage => operators::STAGES,
        Place::StageKeys(stage) => operators::stage_keys(stage),
        Place::GroupValue => operators::ACCUMULATORS,
        Place::Expression => operators::EXPRESSIONS,
        Place::Fields | Place::FieldPath | Place::FieldName | Place::CollectionName => &[],
    }
}

/// A candidate that matched the prefix.
struct Cand<'s> {
    /// The band, best first.
    band: u8,
    kind: ItemKind,
    label: Cow<'s, str>,
    detail: &'s str,
    /// The name it inserts starts with the prefix, without case.
    exact: bool,
    score: u32,
    len: usize,
}

/// The candidates that match the prefix, as they are found.
struct Found<'s> {
    ctx: &'s Context,
    matcher: Matcher,
    /// The prefix, lowercased, for the exact-prefix test.
    lower: Vec<char>,
    /// Only labels the prefix starts, with case (global names).
    by_prefix: bool,
    cands: Vec<Cand<'s>>,
}

impl<'s> Found<'s> {
    fn new(ctx: &'s Context) -> Self {
        Found {
            ctx,
            matcher: Matcher::new(&ctx.prefix),
            lower: ctx.prefix.chars().flat_map(char::to_lowercase).collect(),
            by_prefix: false,
            cands: Vec::new(),
        }
    }

    /// Keeps the collections and views of `database`, in band 0, and gives how far it loaded.
    fn collections(&mut self, catalog: Option<&'s Catalog>, database: &str) -> MetaStatus {
        let Some(cat) = catalog else {
            return MetaStatus::Ready;
        };
        for t in cat.tables(database) {
            let kind = match t.kind {
                TableType::Table => ItemKind::Table,
                TableType::View => ItemKind::View,
            };
            self.add(0, kind, &t.name);
        }
        MetaStatus::of(&cat.state(database))
    }

    /// Keeps the fields the statement names and the ones of `sampled` it does not, in band 0.
    fn fields(&mut self, sampled: &'s [ColumnInfo]) {
        let ctx = self.ctx;
        let named = ctx.extra_fields.iter().map(|name| (name.as_str(), ""));
        let sampled = sampled
            .iter()
            .map(|f| (f.name.as_str(), f.type_name.as_str()));
        // `x.a` and `x[].a` are one path.
        let mut seen = HashSet::new();
        let dollar = matches!(
            &ctx.want,
            Want::Argument {
                place: Place::FieldPath,
                ..
            }
        );
        for (name, detail) in named.chain(sampled) {
            let path = field_path(name);
            // A document may have a field `$price`; in a key it would be an operator, in a
            // path a variable. A path is no name of a field in a document.
            let fits = if ctx.names_only {
                !path.contains('.')
            } else {
                !path.starts_with('$')
            };
            if !fits || !seen.insert(path) {
                continue;
            }
            let label = if dollar {
                Cow::Owned(format!("${name}"))
            } else {
                Cow::Borrowed(name)
            };
            self.push(0, ItemKind::Column, label, detail);
        }
    }

    /// Keeps `label` if it matches the prefix.
    fn add(&mut self, band: u8, kind: ItemKind, label: &'s str) {
        self.push(band, kind, Cow::Borrowed(label), "");
    }

    /// [`Found::add`] with a detail.
    fn push(&mut self, band: u8, kind: ItemKind, label: Cow<'s, str>, detail: &'s str) {
        if self.by_prefix && !label.starts_with(&self.ctx.prefix) {
            return;
        }
        let Some(score) = self.matcher.score(&label) else {
            return;
        };
        let name = match kind {
            ItemKind::Column => field_path(&label),
            _ => Cow::Borrowed(&*label),
        };
        let mut chars = name.chars().flat_map(char::to_lowercase);
        let exact = self.lower.iter().all(|p| chars.next() == Some(*p));
        self.cands.push(Cand {
            band,
            kind,
            exact,
            score,
            len: label.chars().count(),
            label,
            detail,
        });
    }

    /// [`Found::add`] for every label of `labels`.
    fn all(&mut self, band: u8, kind: ItemKind, labels: &'s [&'s str]) {
        for label in labels {
            self.add(band, kind, label);
        }
    }

    /// The best [`MAX_ITEMS`] candidates as items, in order (see [`complete`]).
    fn ranked(mut self) -> Vec<Item> {
        let empty = self.ctx.prefix.is_empty();
        let order = |a: &Cand, b: &Cand| {
            let tie = || {
                if empty {
                    alphabetical(&a.label, &b.label)
                } else {
                    a.len
                        .cmp(&b.len)
                        .then_with(|| alphabetical(&a.label, &b.label))
                }
            };
            a.band
                .cmp(&b.band)
                .then(b.exact.cmp(&a.exact))
                .then(b.score.cmp(&a.score))
                .then_with(tie)
        };
        let mut cands = std::mem::take(&mut self.cands);
        if empty && matches!(self.ctx.want, Want::Argument { .. }) {
            let words = cands.iter().filter(|c| c.band > 0).count();
            let fields = cands.len() - words;
            let room = MAX_ITEMS - words.min(WORDS_KEPT);
            if fields > room {
                // The fields are the best ones: the worst of them go.
                cands.sort_unstable_by(order);
                cands.drain(room..fields);
            }
        }
        if cands.len() > MAX_ITEMS {
            cands.select_nth_unstable_by(MAX_ITEMS - 1, order);
            cands.truncate(MAX_ITEMS);
        }
        cands.sort_unstable_by(order);
        cands.into_iter().map(|c| self.item(c)).collect()
    }

    /// The item of a kept candidate, with its match positions and insertion.
    fn item(&mut self, c: Cand<'_>) -> Item {
        let positions = self
            .matcher
            .positions(&c.label)
            .map(|(_, p)| p)
            .unwrap_or_default();
        Item {
            insertion: insertion(self.ctx, c.kind, &c.label),
            label: c.label.into_owned(),
            kind: c.kind,
            detail: c.detail.to_string(),
            positions,
            qualifier: None,
            qualifier_written: false,
            written: None,
        }
    }
}

/// What accepting an item of `kind` labelled `label` inserts in `ctx`.
fn insertion(ctx: &Context, kind: ItemKind, label: &str) -> Insertion {
    let text = match kind {
        ItemKind::Function => {
            return Insertion::Text {
                text: format!("{label}()"),
                cursor: label.chars().count() + 1,
            }
        }
        _ if ctx.quoted => {
            let name = match kind {
                ItemKind::Column => field_path(label),
                _ => Cow::Borrowed(label),
            };
            let mut text = escape(&name, ctx.quote);
            if !ctx.closed {
                text.push(ctx.quote);
            }
            text
        }
        ItemKind::Column => {
            let name = field_path(label);
            if is_identifier(&name) {
                name.into_owned()
            } else {
                quoted(&name, ctx.quote)
            }
        }
        ItemKind::Table | ItemKind::View if !plain_collection(label) => {
            format!("getCollection({})", quoted(label, ctx.quote))
        }
        _ => label.to_string(),
    };
    Insertion::Text {
        cursor: text.chars().count(),
        text,
    }
}

/// The bytes of the source that accepting an item replaces, `tab` for `Tab` and else for
/// `Enter`, as [`crate::sql::complete::replace_range`] does for SQL:
///
/// - from [`Context::start`];
/// - on `Tab`, to [`Context::word_end`]: through the rest of the name after the cursor;
/// - on `Enter`, to the cursor, except inside a string ([`Context::quoted`]), where it is
///   `word_end` too: the string left is the name chosen and nothing else.
///
/// `Enter` also replaces what `Tab` does for an insertion that [`brings_quotes`].
pub fn replace_range(ctx: &Context, tab: bool) -> Range<usize> {
    let end = if tab || ctx.quoted {
        ctx.word_end
    } else {
        ctx.start + ctx.prefix.len()
    };
    ctx.start..end
}

/// Whether `insertion`, an item's in `ctx`, puts a quoted name where a bare one is
/// (`"a.b"`, `getCollection("a-b")`): the rest of the bare one after it would not be valid.
pub fn brings_quotes(ctx: &Context, insertion: &Insertion) -> bool {
    matches!(insertion, Insertion::Text { text, .. } if !ctx.quoted && text.contains(ctx.quote))
}

/// The path that names field `name` in a statement: without the `[]` that marks an array of
/// documents (`itens[].sku` → `itens.sku`).
fn field_path(name: &str) -> Cow<'_, str> {
    if name.contains("[].") {
        Cow::Owned(name.replace("[].", "."))
    } else {
        Cow::Borrowed(name)
    }
}

/// `name` as a string literal between two `quote`s.
fn quoted(name: &str, quote: char) -> String {
    format!("{quote}{}{quote}", escape(name, quote))
}

/// `name` as the inside of a string literal between two `quote`s.
fn escape(name: &str, quote: char) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        match c {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == quote || c == '\\' => out.extend(['\\', c]),
            c if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') => {
                out.push_str(&format!("\\u{:04x}", u32::from(c)));
            }
            c => out.push(c),
        }
    }
    out
}

/// Whether `name` is an identifier: `[A-Za-z_$][A-Za-z0-9_$]*`.
fn is_identifier(name: &str) -> bool {
    let mut b = name.bytes();
    b.next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_' || c == b'$')
        && b.all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'$')
}

/// Whether collection `name` can go as it is after `db.` and mean the collection: every
/// segment between dots is an identifier, the first is not a database method, none after it
/// is a collection method, and none is a name the shell's objects answer in their own way
/// (`then`, `toString`, `toJSON`, `valueOf`).
fn plain_collection(name: &str) -> bool {
    name.split('.').enumerate().all(|(i, seg)| {
        let methods = if i == 0 {
            methods::DATABASE
        } else {
            methods::COLLECTION
        };
        is_identifier(seg) && !methods.contains(&seg) && !OWN_KEYS.contains(&seg)
    })
}
