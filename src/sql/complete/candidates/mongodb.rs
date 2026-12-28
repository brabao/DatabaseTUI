//! What completion offers inside a `SELECT` of a MongoDB script: the collections, the fields
//! of the ones that the statement names, the aliases, and the functions and words that its
//! reader ([`crate::mongo::sql`]) takes.
//!
//! What differs from the other dialects: a name with dots after `FROM` is one collection, and
//! a path in an expression goes on inside a field; the fields come from the samples of the
//! documents ([`Catalog::fields`]); names keep their case; and with a `JOIN` every field says
//! its collection, as the reader asks.

use std::collections::HashSet;

use crate::db::types::TableType;
use crate::metadata::Catalog;
use crate::mongo::sql::{is_field_name, is_field_path};
use crate::sql::{tokenize, Dialect, TokenKind};

use super::super::dialect::{self, needs_quotes_after_dot, quote_ident, quote_with};
use super::super::{Clause, Context, ContextKind, Source};
use super::{severity, Band, Detail, Found, ItemKind, MetaStatus, Qualify, Request};

/// A collection of the statement that the cursor can name.
struct Seen<'s> {
    /// The whole name (`app.logs`).
    collection: &'s str,
    alias: Option<&'s str>,
}

impl<'s> Seen<'s> {
    /// What qualifies its fields: the alias or the last part of the name.
    fn qualifier(&self) -> &'s str {
        self.alias.unwrap_or_else(|| self.last_part())
    }

    fn last_part(&self) -> &'s str {
        self.collection.rsplit('.').next().unwrap_or_default()
    }

    /// Whether the reader takes the start of `path` for a qualifier of this collection, right
    /// or wrong, and not for a field.
    fn is_start_of(&self, path: &str) -> bool {
        let Some((first, _)) = path.split_once('.') else {
            return false;
        };
        let whole = path.strip_prefix(self.collection);
        first.to_lowercase() == self.qualifier().to_lowercase()
            || first == self.last_part()
            || whole.is_some_and(|rest| rest.starts_with('.'))
    }
}

/// The collections that the cursor sees: the ones before it, as the reader of an `ON` does, or
/// all of them in the list of the `SELECT`, which comes before the `FROM`.
fn seen(ctx: &Context) -> Vec<Seen<'_>> {
    let tables = &ctx.scope.tables;
    let after_from = tables.iter().any(|t| t.offset < ctx.prefix.start);
    let visible = tables
        .iter()
        .filter(|t| !after_from || t.offset < ctx.prefix.start);
    visible
        .filter_map(|t| match &t.source {
            Source::Table(table) => Some(Seen {
                collection: &table.name,
                alias: t.alias.as_deref(),
            }),
            Source::Cte(_) | Source::Subquery(_) => None,
        })
        .collect()
}

/// The collections whose fields fit at the cursor, each with the start of their paths that is
/// already typed (`endereco.`, or nothing).
fn sources(ctx: &Context) -> Vec<(Seen<'_>, String)> {
    let mut seen = seen(ctx);
    match &ctx.kind {
        ContextKind::Expression { clause, .. } if *clause != Clause::Other => {
            seen.into_iter().map(|c| (c, String::new())).collect()
        }
        ContextKind::ColumnOf { qualifier } => {
            let typed = |path: &[String]| path.iter().map(|part| format!("{part}.")).collect();
            let named = |c: &Seen| qualifier.first().is_some_and(|q| q == c.qualifier());
            if let Some(i) = seen.iter().position(named) {
                return vec![(seen.swap_remove(i), typed(&qualifier[1..]))];
            }
            let path: String = typed(qualifier);
            match seen.pop() {
                Some(one) if seen.is_empty() && !one.is_start_of(&path) => vec![(one, path)],
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}

/// The collections whose fields the cursor of a `SELECT` of a MongoDB script asks for, each
/// once.
pub fn sampled_collections(ctx: &Context) -> Vec<&str> {
    let mut found = Vec::new();
    for (c, _) in sources(ctx) {
        if !found.contains(&c.collection) {
            found.push(c.collection);
        }
    }
    found
}

/// Where the path around byte `at` of `statement`, the end of one of its names, ends: past the
/// names right after it, each with its dot. `Tab` replaces up to there with a path.
pub fn path_end(statement: &str, at: usize) -> usize {
    let mut end = at;
    while let Some(rest) = statement[end..].strip_prefix('.') {
        let Some(name) = name_at_start(rest) else {
            break;
        };
        end += 1 + name;
    }
    end
}

/// The length of the name that `text` starts with, with its quotes.
fn name_at_start(text: &str) -> Option<usize> {
    let line = text.lines().next()?;
    let first = *tokenize(line, Dialect::Mongodb).first()?;
    let is_name = matches!(
        first.kind,
        TokenKind::Identifier | TokenKind::QuotedIdentifier | TokenKind::Keyword
    );
    is_name.then_some(first.end)
}

/// The database of the tab.
fn database<'s>(cat: &Catalog<'s>) -> &'s str {
    cat.search_path().first().map_or("", String::as_str)
}

/// How far what the cursor needs has loaded: the list of collections, or the worst of the
/// samples (of the list, for a collection that has none yet).
pub(super) fn status(ctx: &Context, cat: &Catalog) -> MetaStatus {
    let database = database(cat);
    let listed = MetaStatus::of(&cat.state(database));
    if matches!(ctx.kind, ContextKind::TableName { .. }) {
        return listed;
    }
    sampled_collections(ctx)
        .into_iter()
        .map(|c| {
            let state = cat.fields_state(database, c);
            state.map_or(listed, MetaStatus::of)
        })
        .max_by_key(|s| severity(*s))
        .unwrap_or(MetaStatus::Ready)
}

/// A field that fits at the cursor.
pub(super) struct Field<'s> {
    /// Its path, without what is already typed of it and without the `[]` of an array of
    /// documents (`itens[].sku` is `itens.sku`).
    path: String,
    type_name: &'s str,
    collection: &'s str,
    /// What has to go before it.
    qualifier: Option<&'s str>,
}

/// The fields that fit at the cursor. The ones that no `SELECT` can name are left out.
pub(super) fn fields<'s>(ctx: &'s Context, cat: Option<&Catalog<'s>>) -> Vec<Field<'s>> {
    let Some(cat) = cat else {
        return Vec::new();
    };
    let is_joined = seen(ctx).len() > 1;
    let mut found = Vec::new();
    for (c, typed) in sources(ctx) {
        let fields = cat.fields(database(cat), c.collection).unwrap_or_default();
        // `x.a` and `x[].a` are one path.
        let mut paths = HashSet::new();
        for field in fields {
            let whole = field.name.replace("[].", ".");
            let Some(path) = whole.strip_prefix(&typed) else {
                continue;
            };
            if !is_field_path(&whole) || !paths.insert(path.to_string()) {
                continue;
            }
            let bare = ctx.prefix.qualifier.is_empty();
            found.push(Field {
                qualifier: (bare && (is_joined || c.is_start_of(path))).then(|| c.qualifier()),
                path: path.to_string(),
                type_name: &field.type_name,
                collection: c.collection,
            });
        }
    }
    found
}

/// Finds the candidates of `req`'s context, with the `fields` that fit there.
pub(super) fn gather<'s>(req: &Request<'s>, fields: &'s [Field<'s>], f: &mut Found<'s>) {
    let ctx: &'s Context = req.context;
    for field in fields {
        let detail = Detail::Column {
            type_name: field.type_name,
            table: field.collection,
        };
        let qualify = field.qualifier.map_or(Qualify::No, Qualify::By);
        f.add_full(
            Band::Scope,
            ItemKind::Column,
            &field.path,
            detail,
            qualify,
            None,
        );
    }
    let names_only = ctx.prefix.quote.is_some();
    match &ctx.kind {
        ContextKind::TableName { .. } => {
            if let Some(cat) = req.catalog {
                collections(ctx, cat, f);
            }
        }
        ContextKind::Keyword { .. } if !names_only => super::keywords(req.dialect, f),
        // `LIMIT` and `OFFSET` take a number.
        ContextKind::Expression { clause, .. } if *clause != Clause::Other => {
            for c in seen(ctx) {
                let (kind, name) = match c.alias {
                    Some(alias) => (ItemKind::Alias, alias),
                    None => (ItemKind::Table, c.last_part()),
                };
                let detail = match name == c.collection {
                    true => Detail::None,
                    false => Detail::Text(c.collection),
                };
                f.add(Band::Scope, kind, name, detail);
            }
            for alias in ctx.scope.select_aliases.iter().filter(|a| is_field_name(a)) {
                f.add(Band::Scope, ItemKind::Alias, alias, Detail::None);
            }
            if !names_only {
                for (name, args) in dialect::functions(req.dialect) {
                    let detail = Detail::Text(args);
                    f.add(Band::Functions, ItemKind::Function, name, detail);
                }
                super::keywords(req.dialect, f);
            }
        }
        _ => {}
    }
}

/// The collections and views of the tab's database, or what is after the parts typed of their
/// names (`app.`).
fn collections<'s>(ctx: &'s Context, cat: &Catalog<'s>, f: &mut Found<'s>) {
    let typed: String = ctx
        .prefix
        .qualifier
        .iter()
        .map(|part| format!("{part}."))
        .collect();
    for t in cat.tables(database(cat)) {
        let last = t.name.rsplit('.').next().unwrap_or_default();
        if t.name.starts_with('$') || t.name.contains('\0') || !is_field_name(last) {
            continue;
        }
        let Some(rest) = t.name.strip_prefix(&typed) else {
            continue;
        };
        // Only quotes around the whole name write an empty part.
        if !typed.is_empty() && rest.split('.').any(str::is_empty) {
            continue;
        }
        let kind = match t.kind {
            TableType::Table => ItemKind::Table,
            TableType::View => ItemKind::View,
        };
        let detail = match typed.is_empty() {
            true => Detail::None,
            false => Detail::Text(&t.name),
        };
        f.add(Band::Tables, kind, rest, detail);
    }
}

/// The name `label` of `kind` as a `SELECT` has to write it: each part between quotes only
/// when it needs them, or the first one between the quote that is already `open`. The whole
/// name of a collection fits between two quotes, and `only` needs them: a name after it is
/// refused (`FROM only o`). `after_dot`: something goes before it, and
/// then no word is reserved.
pub(super) fn written(label: &str, kind: ItemKind, open: Option<char>, after_dot: bool) -> String {
    let is_collection = matches!(kind, ItemKind::Table | ItemKind::View);
    let is_only = !after_dot && label.eq_ignore_ascii_case("only");
    if is_collection && (open.is_some() || is_only || label.split('.').any(str::is_empty)) {
        return quote_with(label, open.unwrap_or('"'));
    }
    let mut out = String::with_capacity(label.len() + 2);
    for (i, part) in label.split('.').enumerate() {
        if i > 0 {
            out.push('.');
        }
        match open {
            Some(quote) if i == 0 => out.push_str(&quote_with(part, quote)),
            _ if i == 0 && !after_dot => out.push_str(&quote_ident(part, Dialect::Mongodb)),
            _ if needs_quotes_after_dot(part) => out.push_str(&quote_with(part, '"')),
            _ => out.push_str(part),
        }
    }
    out
}
