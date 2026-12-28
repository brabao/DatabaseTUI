//! `JOIN`: the stages that put each document beside the ones that match it, and which part
//! of a `WHERE` may run before them.
//!
//! Each document goes under the name of its collection (`{p: …, c: …}`), so no field of one
//! hides a field of another. A `$lookup` by a field of each side uses the index of the new
//! collection, and leaves an array that the `$unwind` right after it opens: only together
//! does the server not build the whole array, which would have to fit in a document.
//!
//! All of an `ON` says what matches, and nothing of which rows there are: its other
//! conditions are in the `pipeline` of the `$lookup`, where the documents of the collections
//! before it are variables. A `$lookup` takes `null` and a missing field for the same value;
//! in SQL a `NULL` matches nothing, so the `pipeline` leaves out what has it.

use super::ast::{Comparison, Cond, CondKind, Expr, ExprKind, JoinKind, Name, Node, Select};
use super::error::{part, SqlError, SqlErrorKind};
use super::js::{Js, Key};
use super::names::{dotted, variable, Names, Place, Within};
use super::{cond, group};

/// The conditions that `c` is, joined by `AND`: only itself when it is no `AND`.
pub(super) fn parts(c: &Cond) -> Vec<&Cond> {
    match &c.kind {
        CondKind::And(all) => all.iter().flat_map(parts).collect(),
        _ => vec![c],
    }
}

/// Whether `c` has no name but of fields of the first collection.
pub(super) fn is_of_first(c: &Cond, names: &Names<'_>) -> bool {
    let mut is_all = true;
    fields(c, &mut |_, path| {
        is_all &= names.collection_of(path) == Some(0)
    });
    is_all
}

/// Gives to `visit` each field in `c`, with its path.
fn fields<'t>(c: &'t Cond, visit: &mut dyn FnMut(&'t Expr, &'t [Name])) {
    Node::Cond(c).walk(&mut |node| {
        if let Node::Expr(e) = node {
            if let ExprKind::Field(path) = &e.kind {
                visit(e, path);
            }
        }
        true
    });
}

/// The stages of the `JOIN`s of `select`, whose names are `names`: none when it has none.
pub(super) fn stages(select: &Select, names: &Names<'_>) -> Result<Vec<Js>, SqlError> {
    if select.joins.is_empty() {
        return Ok(Vec::new());
    }
    let first = Key::Path(vec![select.from.name.clone()]);
    let root = Js::Var("ROOT", Vec::new());
    let mut stages = vec![Js::op("$replaceWith", Js::Object(vec![(first, root)]))];
    for (i, join) in select.joins.iter().enumerate() {
        // The collection of the first one is of index 1.
        let new = i + 1;
        let name = &join.source.name;
        let names = names.with_first(new + 1).within(Within::On);
        let Match {
            local,
            foreign,
            variables,
            test,
        } = matched(&join.on, new, &names)?;
        let mut lookup = vec![
            (Key::Op("from"), Js::Str(join.source.collection.clone())),
            (Key::Op("localField"), Js::Str(dotted(&local))),
            (Key::Op("foreignField"), Js::Str(dotted(&foreign))),
        ];
        if !variables.is_empty() {
            lookup.push((Key::Op("let"), Js::Object(variables)));
        }
        let pipeline = Js::Array(vec![Js::op("$match", test)]);
        lookup.push((Key::Op("pipeline"), pipeline));
        lookup.push((Key::Op("as"), Js::Str(name.as_str().into())));
        stages.push(Js::op("$lookup", Js::Object(lookup)));
        let found = Js::Field(vec![name.clone()]);
        let unwind = match join.kind {
            JoinKind::Inner => found,
            JoinKind::Left => Js::Object(vec![
                (Key::Op("path"), found),
                (Key::Op("preserveNullAndEmptyArrays"), Js::Bool(true)),
            ]),
        };
        stages.push(Js::op("$unwind", unwind));
    }
    Ok(stages)
}

/// What matches in a `JOIN`.
struct Match {
    /// The path of the field of a collection before it, with the name of the collection.
    local: Vec<Name>,
    /// The path of the field of the new collection.
    foreign: Vec<Name>,
    /// The documents that the test has, each one of a collection before.
    variables: Vec<(Key, Js)>,
    /// The document of query that a document of the new collection has to pass.
    test: Js,
}

/// What `on`, the condition of the `JOIN` of the collection of index `new`, matches.
/// `names` has the collections up to that one.
fn matched(on: &Cond, new: usize, names: &Names<'_>) -> Result<Match, SqlError> {
    group::no_aggregate(Node::Cond(on), SqlErrorKind::AggregateInOn, names)?;
    // A wrong name is said first: the equality may only lack for it.
    let mut wrong = None;
    fields(on, &mut |e, path| {
        if wrong.is_none() {
            wrong = names.place(path, e.span).err();
        }
    });
    if let Some(wrong) = wrong {
        return Err(wrong);
    }
    let mut parts = parts(on);
    let mut equalities = parts.iter().enumerate();
    let equality = equalities.find_map(|(i, c)| Some((i, equality(c, new, names)?)));
    let Some((i, (local, foreign))) = equality else {
        let example = part(&names.equality_of(new));
        return Err(names.refusal(|on| SqlErrorKind::NoJoinEquality(on, example), on.span));
    };
    parts.remove(i);
    let mut cited = Vec::new();
    for c in &parts {
        fields(c, &mut |_, path| {
            let of = names.collection_of(path).filter(|of| *of != new);
            cited.extend(of.filter(|of| !cited.contains(of)));
        });
    }
    let document = |(n, of): (usize, &usize)| {
        let place = names.document(*of).map(Place::value);
        (Key::Internal("v", n), place.unwrap_or(Js::Null))
    };
    let variables = cited.iter().enumerate().map(document).collect();
    let foreign = names.inside(foreign).to_vec();
    let not_null = Js::op("$ne", Js::Null);
    let mut tests = vec![Js::Object(vec![(Key::Path(foreign.clone()), not_null)])];
    let names = names.of(new, cited.into());
    for c in parts {
        tests.push(unfolded(cond::filter(c, true, &names)?));
    }
    Ok(Match {
        local: local.to_vec(),
        foreign,
        variables,
        test: cond::every(tests),
    })
}

/// The operators that take any value: with none other, nothing fails.
const OF_ANY_VALUE: &[&str] = &[
    "$and",
    "$eq",
    "$gt",
    "$gte",
    "$in",
    "$isNumber",
    "$literal",
    "$lt",
    "$lte",
    "$ne",
    "$not",
    "$or",
    "$type",
];

/// `test`, a document of query of a `pipeline`, with each expression that may fail in a `$let`
/// that gives to the variables of the `$lookup` their own names again.
///
/// The server writes the value of such a variable in its place, for each document, and then
/// calculates all that has only constants, also what a `$cond` would never get to: the length
/// of a missing text ends the query. It does not do so with the variables of a `$let`. The
/// others are left as they are, as only without it can a comparison use an index.
fn unfolded(test: Js) -> Js {
    match test {
        Js::Array(items) => Js::Array(items.into_iter().map(unfolded).collect()),
        Js::Object(entries) => {
            let entries = entries.into_iter().map(|(key, js)| match key {
                Key::Op("$expr") => (key, rebound(js)),
                Key::Op("$and" | "$or") => (key, unfolded(js)),
                _ => (key, js),
            });
            Js::Object(entries.collect())
        }
        js => js,
    }
}

/// `e`, or a `$let` with it, as in [`unfolded`].
fn rebound(e: Js) -> Js {
    let (mut may_fail, mut cited, mut own) = (false, Vec::new(), Vec::new());
    look(&e, &mut |js| match js {
        Js::Object(entries) => {
            for (key, _) in entries {
                match key {
                    Key::Op(op) => may_fail |= !OF_ANY_VALUE.contains(op),
                    Key::Internal(_, n) => own.push(*n),
                    Key::Path(_) => {}
                }
            }
        }
        Js::InternalVar(_, n, _) if !cited.contains(n) => cited.push(*n),
        _ => {}
    });
    cited.retain(|n| !own.contains(n));
    cited.sort_unstable();
    if !may_fail || cited.is_empty() {
        return e;
    }
    let again = |n| (Key::Internal("v", n), variable(n, Vec::new()));
    Js::with(cited.into_iter().map(again).collect(), e)
}

/// Gives to `visit` each value of `js`, and itself.
fn look(js: &Js, visit: &mut dyn FnMut(&Js)) {
    visit(js);
    match js {
        Js::Object(entries) => entries.iter().for_each(|(_, js)| look(js, visit)),
        Js::Array(items) => items.iter().for_each(|js| look(js, visit)),
        _ => {}
    }
}

/// The paths of `c`, when it is an equality of a field of a collection before the one of
/// index `new` and of a field of that one, in this order.
fn equality<'t>(c: &'t Cond, new: usize, names: &Names<'_>) -> Option<(&'t [Name], &'t [Name])> {
    let CondKind::Compare(a, Comparison::Equal, b) = &c.kind else {
        return None;
    };
    let (ExprKind::Field(a), ExprKind::Field(b)) = (&a.kind, &b.kind) else {
        return None;
    };
    match (
        names.collection_of(a)? == new,
        names.collection_of(b)? == new,
    ) {
        (true, false) => Some((b, a)),
        (false, true) => Some((a, b)),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
