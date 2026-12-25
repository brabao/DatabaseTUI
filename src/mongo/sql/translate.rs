//! A `SELECT` as an `aggregate` of the shell: which stages it has, in which
//! order.

use std::collections::HashSet;

use crate::lang::token::{Token, TokenKind};
use crate::sql::{self, Dialect};

use super::ast::{Expr, ExprKind, Item, Name, Node, Order, Select};
use super::error::{part, SqlError, SqlErrorKind};
use super::expr::{is_a_choice, may_be_null, value, written};
use super::js::{collection, Js, Key};
use super::names::{Names, Place};
use super::notes::{self, Note};
use super::{cond, literal, parse};

/// What a `SELECT` becomes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Translation {
    /// The statement of the shell, with one stage a line.
    pub js: String,
    /// The names of the columns, in the order of the `SELECT`. `None` when it has
    /// a `*`, as only the documents say which ones there are.
    pub columns: Option<Vec<String>>,
    /// What to tell the person when the `SELECT` finds nothing.
    pub notes: Vec<Note>,
    /// Whether it always gives one row, as an aggregate with no `GROUP BY` does.
    /// Such a row is what a `SELECT` that finds nothing gives.
    pub single_row: bool,
}

/// The `aggregate` that gives what the `SELECT` `statement` asks for: one
/// statement, as [`split_statements`](crate::mongo::split_statements) gives it.
pub fn translate(statement: &str) -> Result<Translation, SqlError> {
    let select = parse::parse(statement)?;
    refuse_what_is_to_come(statement, &select)?;
    let names = Names::new(statement, &select.from);
    let columns = Columns::of(&select, &names)?;
    let mut stages = Stages::default();
    if let Some(filter) = &select.filter {
        let filter = cond::filter(filter, true, &names)?;
        stages.first_filter.push(Js::op("$match", filter));
    }
    stages.sort = sort(&select.order, &columns, &names)?;
    stages.page = page(&select);
    stages.columns.extend(columns.stage(&names)?);
    let collection = collection(&select.from.collection);
    Ok(Translation {
        js: format!("{collection}.aggregate({})", stages.pipeline()),
        columns: columns.names(),
        notes: notes::of_where(&select, &names),
        single_row: false,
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

/// Refuses the parts that are read and not translated yet.
fn refuse_what_is_to_come(statement: &str, select: &Select) -> Result<(), SqlError> {
    let (group, having) = (select.group.first(), select.having.as_ref());
    let join = select.joins.first().map(|join| ("JOIN", join.source.at.0));
    let distinct = select.distinct.then_some(("DISTINCT", 0));
    let group = group.map(|e| ("GROUP BY", e.span.start));
    let having = having.map(|c| ("HAVING", c.span.start));
    let found = join.or(distinct).or(group).or(having);
    found.map_or(Ok(()), |(name, at)| {
        let what = SqlErrorKind::NotYet(name.into());
        let at = at.min(statement.len());
        Err(SqlError { what, at })
    })
}

/// The columns of a `SELECT`.
struct Columns<'t> {
    /// The ones with an expression, each with its name.
    values: Vec<(Name, &'t Expr)>,
    /// Whether all the fields of the document are columns too.
    all: bool,
}

impl<'t> Columns<'t> {
    fn of(select: &'t Select, names: &Names<'_>) -> Result<Columns<'t>, SqlError> {
        let (mut values, mut all) = (Vec::new(), false);
        let mut seen = HashSet::new();
        for item in &select.items {
            let at = match item {
                Item::All(at) => at.0,
                Item::AllOf(name, at) => {
                    names.check_qualifier(name, at.0)?;
                    at.0
                }
                Item::Value(value, alias) => {
                    let name = match alias {
                        Some(alias) => alias.name.clone(),
                        None => name_of(value, names)?,
                    };
                    if !seen.insert(name.clone()) {
                        let what = SqlErrorKind::DuplicateColumn(part(name.as_str()));
                        let at = value.span.start;
                        return Err(SqlError { what, at });
                    }
                    values.push((name, value));
                    continue;
                }
            };
            if all {
                let what = match item {
                    Item::AllOf(name, _) => format!("{}.*", name.as_str()),
                    _ => "*".into(),
                };
                let what = SqlErrorKind::SecondAll(part(&what));
                return Err(SqlError { what, at });
            }
            all = true;
        }
        Ok(Columns { values, all })
    }

    fn names(&self) -> Option<Vec<String>> {
        let names = self.values.iter().map(|(name, _)| name.as_str().into());
        (!self.all).then(|| names.collect())
    }

    /// The stage that leaves only the columns, or adds them to the document.
    /// There is none for a `*` alone.
    fn stage(&self, names: &Names<'_>) -> Result<Option<Js>, SqlError> {
        let mut fields = Vec::with_capacity(self.values.len() + 1);
        let is_id = |(name, _): &(Name, &Expr)| name.as_str() == "_id";
        if !self.all && !self.values.iter().any(is_id) {
            fields.push((Key::Op("_id"), Js::Int(0)));
        }
        for (name, column) in &self.values {
            let js = value(column, names)?;
            let js = match (self.all, js) {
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
        if fields.is_empty() {
            return Ok(None);
        }
        let name = if self.all { "$set" } else { "$project" };
        Ok(Some(Js::op(name, Js::Object(fields))))
    }

    /// The column of the position `n`, which counts from 1. With a `*`, nobody
    /// knows which one it is.
    fn at_position(&self, n: i64) -> Option<&'t Expr> {
        let i = usize::try_from(n).ok()?.checked_sub(1)?;
        let (_, column) = self.values.get(i).filter(|_| !self.all)?;
        Some(column)
    }

    /// The column called `name`.
    fn named(&self, name: &Name) -> Option<&'t Expr> {
        let found = self.values.iter().find(|(n, _)| n == name);
        found.map(|(_, column)| *column)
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

/// The stages of an `ORDER BY`.
fn sort(order: &[Order], columns: &Columns<'_>, names: &Names<'_>) -> Result<Vec<Js>, SqlError> {
    let mut keys: Vec<(SortKey, bool)> = Vec::new();
    let mut seen = HashSet::new();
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
    if keys.is_empty() {
        return Ok(Vec::new());
    }
    let direction = |descending| Js::Int(if descending { -1 } else { 1 });
    let mut directions = Vec::with_capacity(keys.len());
    if keys.iter().all(|(key, _)| matches!(key, SortKey::Field(_))) {
        for (key, descending) in keys {
            if let SortKey::Field(path) = key {
                directions.push((Key::Path(path), direction(descending)));
            }
        }
        return Ok(vec![Js::op("$sort", Js::Object(directions))]);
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
    let document = Js::Field(vec![Name::new("d", 0)?]);
    Ok(vec![
        Js::op("$replaceWith", Js::Object(wrapped)),
        Js::op("$sort", Js::Object(directions)),
        Js::op("$replaceWith", document),
    ])
}

/// What `by` sorts by: a column by its position or its name, or an expression of
/// columns and fields.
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
    // a field are variables around it.
    let mut used = Vec::new();
    Node::Expr(by).any(&mut |node| {
        if let Node::Expr(e) = node {
            if let ExprKind::Field(path) = &e.kind {
                let is_new = |name: &Name| !used.iter().any(|(n, _)| n == name);
                let leads = |column: &Expr| match &column.kind {
                    ExprKind::Field(to) => names
                        .place(to, column.span)
                        .is_ok_and(|place| place.leads(path)),
                    _ => path.len() == 1,
                };
                let column = columns.named(&path[0]).filter(|column| leads(column));
                let column = column.filter(|_| !names.is_qualified(path) && is_new(&path[0]));
                used.extend(column.map(|column| (path[0].clone(), column)));
            }
        }
        false
    });
    let mut places = Vec::with_capacity(used.len());
    let mut variables = Vec::new();
    for (name, column) in used {
        let place = match key_of(column, names)? {
            SortKey::Field(path) => Place::Field(path),
            SortKey::Value(js) => {
                let n = names.new_variable();
                variables.push((Key::Internal("v", n), js));
                Place::Variable(n, Vec::new())
            }
        };
        places.push((name, place));
    }
    let key = key_of(by, &names.with_columns(places))?;
    if variables.is_empty() {
        return Ok(key);
    }
    let body = match key {
        SortKey::Field(path) => Js::Field(path),
        SortKey::Value(js) => js,
    };
    let vars = (Key::Op("vars"), Js::Object(variables));
    let with_variables = Js::Object(vec![vars, (Key::Op("in"), body)]);
    Ok(SortKey::Value(Js::op("$let", with_variables)))
}

fn key_of(e: &Expr, names: &Names<'_>) -> Result<SortKey, SqlError> {
    Ok(match value(e, names)? {
        Js::Field(path) => SortKey::Field(path),
        js => SortKey::Value(js),
    })
}

/// The stages of the `OFFSET` and the `LIMIT`.
fn page(select: &Select) -> Vec<Js> {
    let count = |n: u64| Js::Int(i64::try_from(n).unwrap_or(i64::MAX));
    let mut stages = Vec::new();
    if let Some(offset) = select.offset.filter(|n| *n > 0) {
        stages.push(Js::op("$skip", count(offset)));
    }
    stages.extend(select.limit.map(|limit| match limit {
        // `$limit` does not take a zero. This finds nothing and reads nothing.
        0 => {
            let nothing = Js::ops("$in", Vec::new());
            Js::op("$match", Js::Object(vec![(Key::Op("_id"), nothing)]))
        }
        limit => Js::op("$limit", count(limit)),
    }));
    stages
}

#[cfg(test)]
mod tests;
