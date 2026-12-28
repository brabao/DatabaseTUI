//! A `SELECT` as an `aggregate` of the shell: which stages it has, in which
//! order.

use std::collections::HashSet;

use crate::lang::token::{Token, TokenKind};
use crate::sql::{self, Dialect};

use super::ast::{Cond, Expr, ExprKind, Item, JoinKind, Name, Node, Order, Select};
use super::error::{part, SqlError, SqlErrorKind};
use super::expr::{is_a_choice, may_be_null, paths_read, value, written};
use super::js::{collection, Js, Key};
use super::names::{Column, Names, Place, Texts, Within};
use super::notes::{self, Note};
use super::nothing::{self, Nothing};
use super::{cond, group, join, literal, parse};

/// What a `SELECT` becomes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Translation {
    /// The statement of the shell, with one stage a line.
    pub js: String,
    /// The names of the columns, in the order of the `SELECT`. `None` when it has
    /// a `*`, as only the documents say which ones there are; with a `JOIN`, a `*`
    /// alone is a column for each collection, and only `a.*` is not known.
    pub columns: Option<Vec<String>>,
    /// What to tell the person when the `SELECT` finds nothing.
    pub notes: Vec<Note>,
    /// What to tell the person when it finds something: the notes about a part that the rows
    /// do not prove right, as they may be wrong because of it.
    pub notes_with_rows: Vec<Note>,
    /// Whether it gives one row whatever the documents are, as an aggregate with no
    /// `GROUP BY` does: the row is there when the `SELECT` finds nothing, so it does
    /// not say that something was found, and the [`notes`](Self::notes) go with it.
    ///
    /// It is false with a `HAVING`, which may take the row out for what the documents
    /// are, and with a `LIMIT 0` or an `OFFSET`, which always do. Then there may be no
    /// rows, as in any other `SELECT`.
    pub single_row: bool,
    /// With [`single_row`](Self::single_row), what the columns give when nothing was found,
    /// by their positions. A row with any other value there is of documents that were found.
    /// Without the columns that have some other value, or one only the server knows.
    pub nothing: Vec<(usize, Nothing)>,
}

/// The `aggregate` that gives what the `SELECT` `statement` asks for: one
/// statement, as [`split_statements`](crate::mongo::split_statements) gives it.
pub fn translate(statement: &str) -> Result<Translation, SqlError> {
    let select = parse::parse(statement)?;
    let documents = Names::new(statement, &select)?;
    let columns = Columns::of(&select, &documents)?;
    let documents = documents.knowing(&columns.values);
    let mut stages = Stages::default();
    if let Some(filter) = &select.filter {
        let refusal = SqlErrorKind::AggregateInWhere;
        group::no_aggregate(Node::Cond(filter), refusal, &documents)?;
        // An index of the first collection is only used before the `JOIN`s.
        let (first, rest): (Vec<&Cond>, Vec<&Cond>) = match documents.is_joined() {
            true => {
                let parts = join::parts(filter).into_iter();
                parts.partition(|part| join::is_of_first(part, &documents))
            }
            false => (vec![filter], Vec::new()),
        };
        for (parts, names, to) in [
            (first, documents.of_first(), &mut stages.first_filter),
            (rest, documents.clone(), &mut stages.filter),
        ] {
            if !parts.is_empty() {
                let names = names.within(Within::Where);
                to.push(Js::op("$match", cond::filter_all(&parts, &names)?));
            }
        }
    }
    stages.joins = join::stages(&select, &documents)?;
    // What the rest finds: the documents, or what a group left of them.
    let mut names = documents.clone();
    let mut is_one_row = false;
    if let Some((group, after)) = group::group_by(&select, &columns, &documents)? {
        is_one_row = select.group.is_empty();
        stages.group = group;
        names = after;
        // Of a column that cannot be there, the column is the place to say so.
        columns.stage(&names.afresh())?;
    }
    if let Some(having) = &select.having {
        if !documents.is_joined() {
            // With a `JOIN` no name alone is a field.
            no_column(having, &columns, &documents)?;
        }
        let unseen = columns.values.iter().map(|(name, _)| name.clone());
        let filter = cond::filter(having, true, &names.in_having(unseen.collect()))?;
        stages.having.push(Js::op("$match", filter));
    }
    if select.distinct {
        let (distinct, after) = group::distinct(&columns, &names)?;
        stages.distinct = distinct;
        names = after;
    }
    if (names.grouped().is_some() || names.is_joined()) && select.limit == Some(0) {
        // The one after a group or a `JOIN` would read all of the documents first.
        stages.first_filter.insert(0, no_documents());
    }
    let keys = sort_keys(&select.order, &columns, &names)?;
    match keys_of_first(&keys, &names) {
        Some(keys) => stages.first_sort = sort(keys),
        None => stages.sort = sort(keys),
    }
    stages.page = page(&select);
    stages.columns.extend(columns.stage(&names)?);
    let collection = collection(&select.from.collection);
    let may_lose_it = select.having.is_some() || select.offset > Some(0);
    let single_row = is_one_row && !may_lose_it && select.limit != Some(0);
    let of_nothing = columns.values.iter().enumerate();
    let of_nothing = of_nothing.filter(|_| single_row);
    let nothing = of_nothing.filter_map(|(i, (_, e))| Some((i, nothing::of(e)?)));
    let notes = notes::of(&select, &documents);
    Ok(Translation {
        nothing: nothing.collect(),
        js: format!("{collection}.aggregate({})", stages.pipeline()),
        columns: columns.names,
        notes: notes.all,
        notes_with_rows: notes.with_rows,
        single_row,
    })
}

/// The stages of the pipeline, by what they are for and in the order they run. A
/// stage goes in its place whoever writes it, so no other code knows the order.
#[derive(Default)]
struct Stages {
    /// The part of the `WHERE` that only needs the first collection. An index is
    /// only used by the stages before the first one that changes the documents.
    first_filter: Vec<Js>,
    /// The `ORDER BY`, when it needs only the first collection too.
    first_sort: Vec<Js>,
    /// Each document under the alias of its collection, and the `JOIN`s.
    joins: Vec<Js>,
    /// The rest of the `WHERE`.
    filter: Vec<Js>,
    /// The `GROUP BY` and the aggregates.
    group: Vec<Js>,
    /// The `HAVING`.
    having: Vec<Js>,
    /// The `DISTINCT`.
    distinct: Vec<Js>,
    /// The `ORDER BY`.
    sort: Vec<Js>,
    /// The `OFFSET` and the `LIMIT`.
    page: Vec<Js>,
    /// The columns, after the sort: it may be by a field that is not one of them.
    columns: Vec<Js>,
}

impl Stages {
    fn pipeline(self) -> Js {
        let stages = [
            self.first_filter,
            self.first_sort,
            self.joins,
            self.filter,
            self.group,
            self.having,
            self.distinct,
            self.sort,
            self.page,
            self.columns,
        ];
        Js::Array(stages.into_iter().flatten().collect())
    }
}

/// The columns of a `SELECT`.
pub(super) struct Columns<'t> {
    /// The ones with an expression, each with its name.
    pub(super) values: Vec<(Name, &'t Expr)>,
    /// The columns that are fields of the document as they are.
    all: All,
    /// The names of all of them, when they are known.
    names: Option<Vec<String>>,
}

/// Which fields of the document are columns, besides the ones with an expression.
#[derive(PartialEq)]
enum All {
    None,
    /// All of them. After a `JOIN` each one is the document of a collection.
    Fields,
    /// With a `JOIN`, the ones inside the document of this collection, which is not there
    /// in a row where it `may_be_missing`.
    Of {
        name: Name,
        may_be_missing: bool,
    },
}

impl<'t> Columns<'t> {
    fn of(select: &'t Select, names: &Names<'_>) -> Result<Columns<'t>, SqlError> {
        let (mut values, mut all) = (Vec::new(), All::None);
        let (mut all_names, mut are_known) = (Vec::new(), true);
        // With a `JOIN` a `*` is a column for each collection, called as it is.
        let has_star = select.items.iter().any(|item| matches!(item, Item::All(_)));
        let of_star = names.qualifiers().filter(|_| names.is_joined() && has_star);
        let of_star: Vec<&Name> = of_star.collect();
        let mut seen: HashSet<Name> = of_star.iter().copied().cloned().collect();
        for item in &select.items {
            if let Item::AllOf(name, at) = item {
                names.check_qualifier(name, at.0)?;
            }
            if let Some((text, at)) = item.all().filter(|_| all != All::None) {
                let what = SqlErrorKind::SecondAll(part(&text));
                return Err(SqlError { what, at });
            }
            let Item::Value(value, alias) = item else {
                all = match item {
                    Item::AllOf(name, _) if names.is_joined() => All::Of {
                        name: name.clone(),
                        may_be_missing: select
                            .joins
                            .iter()
                            .any(|join| join.source.name == *name && join.kind == JoinKind::Left),
                    },
                    _ => All::Fields,
                };
                are_known = !of_star.is_empty();
                all_names.extend(of_star.iter().map(|name| name.as_str().to_string()));
                continue;
            };
            let name = match alias {
                Some(alias) => alias.name.clone(),
                None => name_of(value, names)?,
            };
            if !seen.insert(name.clone()) {
                let what = SqlErrorKind::DuplicateColumn(part(name.as_str()));
                let at = value.span.start;
                return Err(SqlError { what, at });
            }
            all_names.push(name.as_str().to_string());
            values.push((name, value));
        }
        Ok(Columns {
            values,
            all,
            names: are_known.then_some(all_names),
        })
    }

    /// The stage that leaves only the columns, or adds them to the document, to all of it
    /// or to the one inside it that is open. There is none for a `*` alone.
    fn stage(&self, names: &Names<'_>) -> Result<Option<Js>, SqlError> {
        let mut fields = Vec::with_capacity(self.values.len() + 1);
        let is_id = |(name, _): &(Name, &Expr)| name.as_str() == "_id";
        let has_all = self.all != All::None;
        if !has_all && !self.values.iter().any(is_id) {
            fields.push((Key::Op("_id"), Js::Int(0)));
        }
        for (name, column) in &self.values {
            let js = value(column, names)?;
            let js = match (has_all, js) {
                // Without a value, the field of the document with this name would stay.
                (true, js) if may_be_null(column) => Js::ops("$ifNull", vec![js, Js::Null]),
                (true, js) => js,
                (false, Js::Field(path)) if path.as_slice() == std::slice::from_ref(name) => {
                    Js::Int(1)
                }
                (false, js) if is_a_choice(&js) => Js::op("$literal", js),
                (false, js) => js,
            };
            fields.push((Key::Path(vec![name.clone()]), js));
        }
        let is_empty = fields.is_empty();
        let fields = Js::Object(fields);
        Ok(match &self.all {
            All::None => Some(Js::op("$project", fields)),
            All::Fields => (!is_empty).then(|| Js::op("$set", fields)),
            All::Of {
                name,
                may_be_missing,
            } => {
                let document = Js::Field(vec![name.clone()]);
                let js = match (is_empty, may_be_missing) {
                    // A document that is not there adds nothing.
                    (false, _) => Js::ops("$mergeObjects", vec![document, fields]),
                    (true, true) => Js::ops("$ifNull", vec![document, Js::Object(Vec::new())]),
                    (true, false) => document,
                };
                Some(Js::op("$replaceWith", js))
            }
        })
    }

    /// The column of the position `n`, which counts from 1. With a `*`, nobody
    /// knows which one it is.
    pub(super) fn at_position(&self, n: i64) -> Option<&'t Expr> {
        let i = usize::try_from(n).ok()?.checked_sub(1)?;
        let (_, column) = self.values.get(i).filter(|_| self.all == All::None)?;
        Some(column)
    }

    /// The column called `name`.
    pub(super) fn named(&self, name: &Name) -> Option<&'t Expr> {
        let found = self.values.iter().find(|(n, _)| n == name);
        found.map(|(_, column)| *column)
    }

    /// The expression of each one, but for the ones where something is refused.
    fn expressions(&self, names: &Names<'_>) -> Texts<()> {
        let mut texts = Texts::default();
        for (_, e) in &self.values {
            if let Ok(js) = value(e, &names.afresh()) {
                texts.insert(e, js.to_string(), ());
            }
        }
        texts
    }
}

/// The name of a column with no alias: the last part of a path, or
/// [the text](name_of_text) of the expression.
fn name_of(column: &Expr, names: &Names<'_>) -> Result<Name, SqlError> {
    if let ExprKind::Field(path) = &column.kind {
        return Ok(path[path.len() - 1].clone());
    }
    Name::new(&name_of_text(names.text(column.span)), column.span.start)
}

/// `text`, an expression, as the name of a column: each path in it as the name of
/// its own column would be, no comments, and `_` for what the name of a field
/// cannot have.
fn name_of_text(text: &str) -> String {
    let mut tokens = sql::tokenize(text, Dialect::Mongodb);
    tokens.retain(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment));
    let written = |t: &Token| &text[t.start..t.end];
    let mut name = String::with_capacity(text.len());
    let (mut i, mut end) = (0, 0);
    while i < tokens.len() {
        let start = tokens[i].start;
        // Only a path has a dot that is a token.
        while i + 2 < tokens.len() && written(&tokens[i + 1]) == "." {
            i += 2;
        }
        if start > end {
            name.push(' ');
        }
        let last = written(&tokens[i]);
        match tokens[i].kind {
            TokenKind::QuotedIdentifier => {
                name.push_str(&literal::unquote(last).unwrap_or_else(|| last.into()));
            }
            _ => name.push_str(last),
        }
        end = tokens[i].end;
        i += 1;
    }
    let words: Vec<_> = name.split_whitespace().collect();
    let name = words.join(" ").replace(['.', '\0'], "_");
    match name.strip_prefix('$') {
        Some(rest) => format!("_{rest}"),
        None => name,
    }
}

/// What a row is sorted by.
enum SortKey {
    /// A field of the document, which an index may have in order.
    Field(Vec<Name>),
    /// Another value, which a `$sort` takes only from a field.
    Value(Js),
}

/// What each part of an `ORDER BY` sorts by, and whether from the greatest to the least.
fn sort_keys(
    order: &[Order],
    columns: &Columns<'_>,
    names: &Names<'_>,
) -> Result<Vec<(SortKey, bool)>, SqlError> {
    let mut keys = Vec::new();
    let mut seen = HashSet::new();
    if order.is_empty() {
        return Ok(keys);
    }
    let names = &names.with_expressions(columns.expressions(names));
    for Order { by, descending } in order {
        let key = sort_key(by, columns, names)?;
        // The first time decides; and an object has a key only once.
        let is_new = match &key {
            SortKey::Field(path) => seen.insert(path.clone()),
            SortKey::Value(_) => true,
        };
        if is_new {
            keys.push((key, *descending));
        }
    }
    Ok(keys)
}

/// `keys` as fields of the documents of the first collection, when there is a `JOIN` and
/// they all are. A sort before the `JOIN`s, which keep the order, may use an index.
fn keys_of_first(keys: &[(SortKey, bool)], names: &Names<'_>) -> Option<Vec<(SortKey, bool)>> {
    // After a group the documents are others.
    if !names.is_joined() || names.grouped().is_some() {
        return None;
    }
    let of_first = |(key, descending): &(SortKey, bool)| match key {
        SortKey::Field(path) if names.collection_of(path) == Some(0) => {
            Some((SortKey::Field(names.inside(path).to_vec()), *descending))
        }
        _ => None,
    };
    keys.iter().map(of_first).collect()
}

/// The stages of an `ORDER BY` of `keys`.
fn sort(keys: Vec<(SortKey, bool)>) -> Vec<Js> {
    if keys.is_empty() {
        return Vec::new();
    }
    let direction = |descending| Js::Int(if descending { -1 } else { 1 });
    let mut directions = Vec::with_capacity(keys.len());
    if keys.iter().all(|(key, _)| matches!(key, SortKey::Field(_))) {
        for (key, descending) in keys {
            if let SortKey::Field(path) = key {
                directions.push((Key::Path(path), direction(descending)));
            }
        }
        return vec![Js::op("$sort", Js::Object(directions))];
    }
    // The document goes inside another, where no key takes the name of a field.
    let mut wrapped = vec![(Key::Op("d"), Js::Var("ROOT", Vec::new()))];
    for (n, (key, descending)) in keys.into_iter().enumerate() {
        let js = match key {
            SortKey::Field(path) => Js::Field(path),
            SortKey::Value(js) => js,
        };
        wrapped.push((Key::Internal("k", n), js));
        directions.push((Key::Internal("k", n), direction(descending)));
    }
    let document = Js::Field(vec![Name::internal("d", None)]);
    vec![
        Js::op("$replaceWith", Js::Object(wrapped)),
        Js::op("$sort", Js::Object(directions)),
        Js::op("$replaceWith", document),
    ]
}

/// A column that an expression names, its expression and whether it
/// [has parts](Column::has_parts).
type Used<'t> = (Name, &'t Expr, bool);

/// Refuses the first name in `having`, out of the aggregates, that is of a column and is
/// not known to be of a field. As the field, which may not be there, it would find
/// nothing and not say why; and this is so in what the groups are by too.
fn no_column(having: &Cond, columns: &Columns<'_>, names: &Names<'_>) -> Result<(), SqlError> {
    let fields = group::fields_of(columns, names);
    let mut found = None;
    Node::Cond(having).walk(&mut |node| {
        let Node::Expr(e) = node else {
            return found.is_none();
        };
        if let (ExprKind::Field(path), None) = (&e.kind, found) {
            let column = columns.named(&path[0]);
            let column = column.filter(|_| !names.is_qualified(path) && !fields.contains(&path[0]));
            let is_in = |column| path.len() == 1 || is_another_field(column, &path[0], names);
            found = column
                .filter(|column| is_in(column))
                .map(|_| (path, e.span));
        }
        found.is_none() && !matches!(e.kind, ExprKind::Aggregate(_))
    });
    match found {
        Some((path, span)) => Err(names.column_in_having(path, span)),
        None => Ok(()),
    }
}

/// Whether `column`, called `name`, is a field of the document with another name.
fn is_another_field(column: &Expr, name: &Name, names: &Names<'_>) -> bool {
    match &column.kind {
        ExprKind::Field(path) => names.inside(path).first() != Some(name),
        _ => false,
    }
}

/// What `by` sorts by: a column by its position, its name or its expression, or an
/// expression of columns and fields.
fn sort_key(by: &Expr, columns: &Columns<'_>, names: &Names<'_>) -> Result<SortKey, SqlError> {
    let column = match &by.kind {
        ExprKind::Int(n) => columns.at_position(*n),
        ExprKind::Field(path) if path.len() == 1 => columns.named(&path[0]),
        _ => None,
    };
    if let Some(column) = column {
        return key_of(column, names);
    }
    if written(by).is_some() || by.kind == ExprKind::Null {
        return Err(names.refusal(SqlErrorKind::NoOrder, by.span));
    }
    // The columns that the expression names, each one once: the ones that are not
    // a field are variables around it. In an aggregate, a name is a field; and in
    // `-a`, the expression of the column `-a AS a`, it is the one it is there.
    let mut used: Vec<Used> = Vec::new();
    paths_read(Node::Expr(by), names, &mut |path| {
        let is_new = !used.iter().any(|(name, ..)| *name == path[0]);
        let column = columns.named(&path[0]);
        let column = column.filter(|_| is_new && !names.is_qualified(path));
        if let Some(column) = column {
            let has_parts = is_another_field(column, &path[0], names);
            if path.len() == 1 || has_parts {
                used.push((path[0].clone(), column, has_parts));
            }
        }
    });
    let mut places = Vec::with_capacity(used.len());
    let mut variables = Vec::new();
    for (name, column, has_parts) in used {
        let place = match key_of(column, names)? {
            SortKey::Field(path) => Place::Field(path),
            SortKey::Value(js) => {
                let n = names.new_variable();
                variables.push((Key::Internal("v", n), js));
                Place::Variable(n, Vec::new())
            }
        };
        places.push(Column {
            name,
            place,
            has_parts,
        });
    }
    let key = key_of(by, &names.with_columns(places))?;
    if variables.is_empty() {
        return Ok(key);
    }
    let body = match key {
        SortKey::Field(path) => Js::Field(path),
        SortKey::Value(js) => js,
    };
    Ok(SortKey::Value(Js::with(variables, body)))
}

fn key_of(e: &Expr, names: &Names<'_>) -> Result<SortKey, SqlError> {
    Ok(match value(e, names)? {
        Js::Field(path) => SortKey::Field(path),
        js => SortKey::Value(js),
    })
}

/// The stage that finds nothing, and reads nothing when it is the first one.
fn no_documents() -> Js {
    let of_none = Js::ops("$in", Vec::new());
    Js::op("$match", Js::Object(vec![(Key::Op("_id"), of_none)]))
}

/// The stages of the `OFFSET` and the `LIMIT`.
fn page(select: &Select) -> Vec<Js> {
    let count = |n: u64| Js::Int(i64::try_from(n).unwrap_or(i64::MAX));
    let mut stages = Vec::new();
    if let Some(offset) = select.offset.filter(|n| *n > 0) {
        stages.push(Js::op("$skip", count(offset)));
    }
    stages.extend(select.limit.map(|limit| match limit {
        // `$limit` does not take a zero.
        0 => no_documents(),
        limit => Js::op("$limit", count(limit)),
    }));
    stages
}

#[cfg(test)]
pub(super) mod tests;
