//! `GROUP BY`, the aggregates and `DISTINCT`: the `$group` that each one becomes,
//! and what the rest of the `SELECT` finds after it.
//!
//! A `$group` has two kinds of values, its keys (`k0`, `k1`…, inside `_id`) and its
//! aggregates (`a0`, `a1`…), and leaves nothing else of the documents. What it
//! [calculated] is known by the JavaScript that it is made from: two
//! expressions with the same one mean the same, however each was written. So
//! `cond` and `expr` translate what comes after it as they do the rest. A
//! `DISTINCT` is a group by all of the columns, which may come after the other.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::ast::{Aggregate, Expr, ExprKind, Item, Name, Node, Select};
use super::error::{part, SqlError, SqlErrorKind};
use super::expr::{is_not_null, kind, may_be_null, value, written, Kind};
use super::js::{Js, Key};
use super::names::{Grouped, Names, Place, Texts, Within};
use super::translate::Columns;

/// Where the value of `e` is, when the group before `names` calculated the whole of
/// it. A field has a [place](Names::place) of its own, and a written value needs
/// none.
pub(super) fn calculated(e: &Expr, names: &Names<'_>) -> Result<Option<Place>, SqlError> {
    let Some(grouped) = names.grouped() else {
        return Ok(None);
    };
    let before = grouped.before.afresh();
    if let ExprKind::Aggregate(aggregate) = &e.kind {
        let js = match before.grouped() {
            None => accumulator(aggregate, &before)?,
            Some(_) => value(e, &before)?,
        };
        let place = grouped.place(&js);
        return match place {
            Some(place) => Ok(Some(place)),
            None => Err(names.refusal(grouped.refusal, e.span)),
        };
    }
    if matches!(e.kind, ExprKind::Null | ExprKind::Field(_)) || written(e).is_some() {
        return Ok(None);
    }
    // What is wrong in it, if anything, is in one of its parts, which are looked at
    // next.
    Ok(value(e, &before).ok().and_then(|js| grouped.place(&js)))
}

/// What a `$group` has for `aggregate`. The set of a `COUNT(DISTINCT a)` is counted
/// in the [next stage](Group::stages).
fn accumulator(aggregate: &Aggregate, names: &Names<'_>) -> Result<Js, SqlError> {
    let names = &names.within(Within::Aggregate);
    let one = || Js::op("$sum", Js::Int(1));
    let number = |of: &Expr| {
        no_aggregate(Node::Expr(of), SqlErrorKind::NestedAggregate, names)?;
        match kind(of) {
            // The server leaves them out, and says nothing.
            Some(kind) if kind != Kind::Number => {
                Err(names.refusal(SqlErrorKind::NotANumber, of.span))
            }
            _ => value(of, names),
        }
    };
    Ok(match aggregate {
        Aggregate::CountRows => one(),
        Aggregate::Count(of) => {
            let js = value(of, names)?;
            if !may_be_null(of) {
                return Ok(one());
            }
            let count = vec![is_not_null(js), Js::Int(1), Js::Int(0)];
            Js::op("$sum", Js::ops("$cond", count))
        }
        Aggregate::CountDistinct(of) => {
            let js = value(of, names)?;
            // What is missing does not go into the set, and a `null` would.
            let js = match may_be_null(of) {
                true => Js::ops("$ifNull", vec![js, Js::Var("REMOVE", Vec::new())]),
                false => js,
            };
            Js::op("$addToSet", js)
        }
        Aggregate::Sum(of) => Js::op("$sum", number(of)?),
        Aggregate::Avg(of) => Js::op("$avg", number(of)?),
        Aggregate::Min(of) => Js::op("$min", value(of, names)?),
        Aggregate::Max(of) => Js::op("$max", value(of, names)?),
    })
}

/// A `$group` while its values are gathered.
struct Group<'t> {
    /// The names before it.
    before: Names<'t>,
    keys: Vec<(Key, Js)>,
    aggregates: Vec<(Key, Js)>,
    /// The aggregates that are a set, and the number that each one becomes.
    sizes: Vec<(Key, Js)>,
    /// What each aggregate is of no documents.
    of_nothing: Vec<(Key, Js)>,
    /// The path to each value, as [`Grouped`] has it.
    places: Texts<Vec<Name>>,
}

impl<'t> Group<'t> {
    fn new(before: &Names<'t>) -> Group<'t> {
        Group {
            before: before.clone(),
            keys: Vec::new(),
            aggregates: Vec::new(),
            sizes: Vec::new(),
            of_nothing: Vec::new(),
            places: Texts::default(),
        }
    }

    /// Groups by `e`, which is in the part `within` of the `SELECT`, too, unless there is a key
    /// that means the same.
    fn add_key(&mut self, e: &Expr, within: Within) -> Result<(), SqlError> {
        let js = value(e, &self.before.within(within).afresh())?;
        let n = self.keys.len();
        let place = vec![Name::internal("_id", None), Name::internal("k", Some(n))];
        if self.places.insert(e, js.to_string(), place) {
            // With two keys the server tells `null` from what is missing.
            let js = Js::ops("$ifNull", vec![js, Js::Null]);
            self.keys.push((Key::Internal("k", n), js));
        }
        Ok(())
    }

    /// Calculates too each aggregate in `node`, unless there is one that means the
    /// same.
    fn add_aggregates(&mut self, node: Node<'_>) -> Result<(), SqlError> {
        let mut found = Vec::new();
        node.walk(&mut |node| match node {
            Node::Expr(e) => match &e.kind {
                ExprKind::Aggregate(aggregate) => {
                    found.push((e, aggregate));
                    false
                }
                _ => true,
            },
            Node::Cond(_) => true,
        });
        for (e, aggregate) in found {
            let js = accumulator(aggregate, &self.before.afresh())?;
            let n = self.aggregates.len();
            let (key, name) = (Key::Internal("a", n), Name::internal("a", Some(n)));
            if !self.places.insert(e, js.to_string(), vec![name.clone()]) {
                continue;
            }
            if matches!(aggregate, Aggregate::CountDistinct(_)) {
                let size = Js::op("$size", Js::Field(vec![name]));
                self.sizes.push((key.clone(), size));
            }
            let of_nothing = match may_be_null(e) {
                true => Js::Null,
                false => Js::Int(0),
            };
            self.of_nothing.push((key.clone(), of_nothing));
            self.aggregates.push((key, js));
        }
        Ok(())
    }

    /// The names after it, where anything that is not one of its values has the
    /// `refusal`.
    fn names(&self, refusal: fn(String) -> SqlErrorKind) -> Names<'t> {
        Names::after(Grouped {
            before: self.before.clone(),
            places: Rc::new(self.places.clone()),
            without: HashSet::new(),
            refusal,
        })
    }

    /// The stages of a group for each value of the keys, or of `one_row`: a group of
    /// all the documents, which is there when there are none too.
    fn stages(self, one_row: bool) -> Vec<Js> {
        let id = match one_row {
            true => Js::Null,
            false => Js::Object(self.keys),
        };
        let mut body = vec![(Key::Op("_id"), id)];
        body.extend(self.aggregates);
        let mut stages = vec![Js::op("$group", Js::Object(body))];
        if !self.sizes.is_empty() {
            stages.push(Js::op("$set", Js::Object(self.sizes)));
        }
        if one_row {
            // Of no documents a `$group` gives nothing, and a `$facet` one document.
            let first = Js::Array(vec![Js::op("$limit", Js::Int(1))]);
            let rows = Js::Object(vec![(Key::Op("r"), first)]);
            stages.push(Js::op("$facet", rows));
            let row = Js::op("$first", Js::Field(vec![Name::internal("r", None)]));
            let row = Js::ops("$ifNull", vec![row, Js::Object(self.of_nothing)]);
            stages.push(Js::op("$replaceWith", row));
        }
        stages
    }
}

/// The stages of the `GROUP BY` and of the aggregates of `select`, and the names after
/// them; nothing when it has no groups. A `HAVING` or an aggregate alone makes one
/// group of all the documents.
pub(super) fn group_by<'t>(
    select: &Select,
    columns: &Columns<'_>,
    names: &Names<'t>,
) -> Result<Option<(Vec<Js>, Names<'t>)>, SqlError> {
    let columns_of = select.items.iter().filter_map(|item| match item {
        Item::Value(column, _) => Some(Node::Expr(column)),
        Item::All(_) | Item::AllOf(..) => None,
    });
    let having = select.having.iter().map(Node::Cond);
    let order = select.order.iter().map(|order| Node::Expr(&order.by));
    let after: Vec<Node<'_>> = columns_of.chain(having).chain(order).collect();
    let has_aggregate = after.iter().any(|node| node.any(&mut is_aggregate));
    if select.group.is_empty() && select.having.is_none() && !has_aggregate {
        return Ok(None);
    }
    if let Some((all, at)) = select.items.iter().find_map(Item::all) {
        let what = SqlErrorKind::AllWithGroup(part(&all));
        return Err(SqlError { what, at });
    }
    let mut group = Group::new(names);
    for key in keys(select, columns, names)? {
        group.add_key(key, Within::GroupBy)?;
    }
    for node in after {
        group.add_aggregates(node)?;
    }
    let names = group.names(SqlErrorKind::NotGrouped);
    Ok(Some((group.stages(select.group.is_empty()), names)))
}

/// The stages of a `SELECT DISTINCT` of `columns`, and the names after them.
pub(super) fn distinct<'t>(
    columns: &Columns<'_>,
    names: &Names<'t>,
) -> Result<(Vec<Js>, Names<'t>), SqlError> {
    let mut group = Group::new(names);
    for (_, column) in &columns.values {
        group.add_key(column, Within::Select)?;
    }
    let names = group.names(SqlErrorKind::DistinctOrder);
    Ok((group.stages(false), names))
}

/// What `select` groups by, with the column in the place of its position and of its
/// name.
///
/// A name is the field, as in SQL, where the column of that name is one only if there
/// is no such field; and nothing here says which fields there are. When a column is only
/// the field, both are the same. When one has the field in it, there is one. The other
/// names are [`Doubtful`].
fn keys<'e>(
    select: &'e Select,
    columns: &Columns<'e>,
    names: &Names<'_>,
) -> Result<Vec<&'e Expr>, SqlError> {
    let mut keys = Vec::with_capacity(select.group.len());
    let fields = fields_of(columns, names);
    let mut doubtful: Vec<Doubtful> = Vec::new();
    let mut seen = HashSet::new();
    for by in &select.group {
        no_aggregate(Node::Expr(by), SqlErrorKind::AggregateInGroupBy, names)?;
        let no_group = || names.refusal(SqlErrorKind::NoGroup, by.span);
        let (column, name) = match &by.kind {
            ExprKind::Int(n) => (Some(columns.at_position(*n).ok_or_else(no_group)?), None),
            _ if is_constant(by) => return Err(no_group()),
            ExprKind::Field(path) if path.len() == 1 => match columns.named(&path[0]) {
                Some(column) if is_field(column, &path[0], names) => (Some(column), None),
                column => {
                    let column = column.filter(|_| !fields.contains(&path[0]));
                    (column, Some(&path[0]))
                }
            },
            _ => (None, None),
        };
        let Some(column) = column else {
            keys.push(by);
            continue;
        };
        if Node::Expr(column).any(&mut is_aggregate) {
            let what = SqlErrorKind::AggregateInGroupBy(part(names.text(column.span)));
            let at = by.span.start;
            return Err(SqlError { what, at });
        }
        let Some(name) = name else {
            keys.push(column);
            continue;
        };
        if seen.insert(name) {
            let i = keys.len();
            let text = value(column, &names.afresh())?.to_string();
            doubtful.push(Doubtful {
                i,
                name,
                column,
                text,
            });
            keys.push(by);
        }
    }
    decide(doubtful, &mut keys, names)?;
    Ok(keys)
}

/// Whether `e` is a written value, which a `GROUP BY` does not take.
pub(super) fn is_constant(e: &Expr) -> bool {
    e.kind == ExprKind::Null || written(e).is_some()
}

/// Whether `column` is only the field called `name` of a document.
fn is_field(column: &Expr, name: &Name, names: &Names<'_>) -> bool {
    match &column.kind {
        ExprKind::Field(path) => names.inside(path) == std::slice::from_ref(name),
        _ => false,
    }
}

/// A name in a `GROUP BY` that is a column and may be a field too.
struct Doubtful<'e> {
    /// Its index among the keys.
    i: usize,
    name: &'e Name,
    column: &'e Expr,
    /// The JavaScript of the column.
    text: String,
}

/// Puts the column in the place of each name in `keys` that is not a field.
///
/// SQL takes a `SELECT` where a name is the field only when the column of that name can
/// be calculated from the other keys. Its groups are then the same without the field,
/// where the column would only repeat the others: so the name is the field, whether
/// there is one or not. Any other name is the column. A `HAVING` would tell the field
/// from the column, and [does not take](SqlErrorKind::ColumnInHaving) such a name.
///
/// With more names as fields, less can be calculated. So the names that can be fields
/// are the ones that can be the only one, if they can all be at once: when they cannot,
/// as `x` and `y` of `a AS x, a AS y`, the answer depends on which of them there is.
///
/// With a `JOIN`, nothing says of which collection the field would be: a name that can be
/// one is refused.
fn decide<'e>(
    doubtful: Vec<Doubtful<'e>>,
    keys: &mut [&'e Expr],
    names: &Names<'_>,
) -> Result<(), SqlError> {
    if doubtful.is_empty() {
        return Ok(());
    }
    // As if they were all columns, and how many keys give each value.
    let mut group = Group::new(names);
    let mut times: HashMap<&str, usize> = HashMap::new();
    for doubtful in &doubtful {
        group.add_key(doubtful.column, Within::Select)?;
        *times.entry(&doubtful.text).or_default() += 1;
    }
    let mut certain = Group::new(names);
    let mut names_left = doubtful.iter().map(|doubtful| doubtful.i).peekable();
    for (i, key) in keys.iter().enumerate() {
        if names_left.next_if_eq(&i).is_none() {
            certain.add_key(key, Within::GroupBy)?;
            group.add_key(key, Within::GroupBy)?;
        }
    }
    let places = Rc::new(group.places);
    // The names after the group, with these as fields.
    let with_fields = |fields: &[&Doubtful<'e>]| {
        let mut of_fields: HashMap<&str, usize> = HashMap::new();
        for name in fields {
            *of_fields.entry(&name.text).or_default() += 1;
        }
        let is_gone = |(text, n): &(&str, usize)| {
            times.get(text) == Some(n) && certain.places.get(text).is_none()
        };
        let without = of_fields.into_iter().filter(is_gone);
        let without = without.map(|(text, _)| text.to_string()).collect();
        Names::after(Grouped {
            before: names.clone(),
            places: places.clone(),
            without,
            refusal: SqlErrorKind::NotGrouped,
        })
    };
    let has = |names: &Names<'_>, name: &Doubtful<'_>| value(name.column, names).is_ok();
    let is_field = |name: &&Doubtful<'e>| has(&with_fields(&[*name]), name);
    let fields: Vec<_> = doubtful.iter().filter(is_field).collect();
    let refused = match names.is_joined() {
        true => fields.first(),
        false => {
            let after = with_fields(&fields);
            fields.iter().rev().find(|name| !has(&after, name))
        }
    };
    if let Some(name) = refused {
        let span = keys[name.i].span;
        let field = names.qualified(name.name);
        let refused = |text| match is_constant(name.column) {
            true => SqlErrorKind::ConstantInGroupBy(text, field),
            false => SqlErrorKind::ColumnOrField(text, field),
        };
        return Err(SqlError {
            what: refused(part(names.text(span))),
            at: span.start,
        });
    }
    let fields: HashSet<usize> = fields.iter().map(|name| name.i).collect();
    for name in doubtful.iter().filter(|name| !fields.contains(&name.i)) {
        keys[name.i] = name.column;
    }
    Ok(())
}

/// The fields of the documents that `columns` have, by the first part of their paths
/// inside the document.
pub(super) fn fields_of(columns: &Columns<'_>, names: &Names<'_>) -> HashSet<Name> {
    let mut fields = HashSet::new();
    for (_, column) in &columns.values {
        Node::Expr(column).walk(&mut |node| {
            if let Node::Expr(e) = node {
                if let ExprKind::Field(path) = &e.kind {
                    let is_whole = !names.is_joined() || names.is_qualified(path);
                    if is_whole && names.place(path, e.span).is_ok() {
                        fields.extend(names.inside(path).first().cloned());
                    }
                }
            }
            true
        });
    }
    fields
}

fn is_aggregate(node: Node<'_>) -> bool {
    match node {
        Node::Expr(e) => matches!(e.kind, ExprKind::Aggregate(_)),
        Node::Cond(_) => false,
    }
}

/// Refuses the first aggregate in `node`.
pub(super) fn no_aggregate(
    node: Node<'_>,
    refusal: fn(String) -> SqlErrorKind,
    names: &Names<'_>,
) -> Result<(), SqlError> {
    let mut found = None;
    node.any(&mut |node| {
        if let Node::Expr(e) = node {
            found = is_aggregate(node).then_some(e.span);
        }
        found.is_some()
    });
    match found {
        Some(span) => Err(names.refusal(refusal, span)),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests;
