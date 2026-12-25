//! Conditions, in two forms: a document of query ([`filter`]), which can use an
//! index, and an expression ([`boolean`]).
//!
//! In SQL a condition is true, false or, when a `NULL` is compared, neither; a
//! row stays only when it is true. The server has only true and false, and its
//! `$not` takes "neither" for true. So no condition is wrapped in one: a `NOT` goes down to
//! the comparisons, and each one has two forms, one for when it is true and one
//! for when it is false. A `NULL` is in neither.

use std::collections::HashSet;

use super::ast::{Comparison, Cond, CondKind, Expr, ExprKind, Name};
use super::error::SqlError;
use super::expr::{all_of, bind, is_not_null, kind, may_be_null, value, written, Kind, Used};
use super::group;
use super::js::{regex_quote, Js, Key};
use super::names::{Names, Place};

impl Comparison {
    /// The one that is true when this one is false, `NULL` aside.
    fn opposite(self) -> Comparison {
        match self {
            Comparison::Equal => Comparison::NotEqual,
            Comparison::NotEqual => Comparison::Equal,
            Comparison::Less => Comparison::GreaterOrEqual,
            Comparison::LessOrEqual => Comparison::Greater,
            Comparison::Greater => Comparison::LessOrEqual,
            Comparison::GreaterOrEqual => Comparison::Less,
        }
    }

    /// The one that says the same with the sides changed.
    fn mirrored(self) -> Comparison {
        match self {
            Comparison::Equal | Comparison::NotEqual => self,
            Comparison::Less => Comparison::Greater,
            Comparison::LessOrEqual => Comparison::GreaterOrEqual,
            Comparison::Greater => Comparison::Less,
            Comparison::GreaterOrEqual => Comparison::LessOrEqual,
        }
    }

    fn operator(self) -> &'static str {
        match self {
            Comparison::Equal => "$eq",
            Comparison::NotEqual => "$ne",
            Comparison::Less => "$lt",
            Comparison::LessOrEqual => "$lte",
            Comparison::Greater => "$gt",
            Comparison::GreaterOrEqual => "$gte",
        }
    }
}

/// `a op b`, or the same with the sides changed when only the first one is a
/// written value.
fn written_last<'t>(a: &'t Expr, op: Comparison, b: &'t Expr) -> (&'t Expr, Comparison, &'t Expr) {
    match written(a).is_some() && written(b).is_none() {
        true => (b, op.mirrored(), a),
        false => (a, op, b),
    }
}

/// `parts`, each one once, with the ones that are a list of the operator `name`
/// opened. For `$and` and `$or`, neither changes what the whole says.
fn opened(name: &'static str, parts: Vec<Js>) -> Vec<Js> {
    let mut all = Vec::with_capacity(parts.len());
    for part in parts {
        match only_entry(part) {
            Ok((Key::Op(op), Js::Array(inside))) if op == name => all.extend(inside),
            Ok(entry) => all.push(Js::Object(vec![entry])),
            Err(part) => all.push(part),
        }
    }
    let mut seen = HashSet::new();
    all.retain(|part| seen.insert(part.to_string()));
    all
}

/// The key and the value of `js`, if it is an object with only one.
fn only_entry(js: Js) -> Result<(Key, Js), Js> {
    match js {
        Js::Object(mut entries) if entries.len() == 1 => Ok(entries.remove(0)),
        js => Err(js),
    }
}

/// `parts` in one list of the operator `name`, or the part when it is only one.
fn joined(name: &'static str, parts: Vec<Js>) -> Js {
    let mut all = opened(name, parts);
    match all.len() {
        1 => all.remove(0),
        _ => Js::ops(name, all),
    }
}

// The form of a document of query.

/// A document of query for the documents where `c` is true, or where it is false
/// when not `truth`.
pub(crate) fn filter(c: &Cond, truth: bool, names: &Names<'_>) -> Result<Js, SqlError> {
    let (all, is_and) = match &c.kind {
        CondKind::Not(of) => return filter(of, !truth, names),
        CondKind::And(all) => (all, truth),
        CondKind::Or(all) => (all, !truth),
        CondKind::Compare(a, op, b) => {
            let op = if truth { *op } else { op.opposite() };
            return compared(a, op, b, names);
        }
        CondKind::Between { of, low, high } if is_short(of, names) => {
            return between(of, low, high, truth, names);
        }
        CondKind::In(of, list) if is_short(of, names) => {
            if let Some(js) = one_of(of, list, truth, names)? {
                return Ok(js);
            }
            return Ok(Js::op("$expr", boolean(c, truth, names)?));
        }
        CondKind::IsNull(of) => {
            if let Some(path) = field(of, names)? {
                let null = match truth {
                    true => Js::Null,
                    false => Js::op("$ne", Js::Null),
                };
                return Ok(on(path, null));
            }
            return Ok(Js::op("$expr", boolean(c, truth, names)?));
        }
        CondKind::Like {
            of,
            pattern,
            ignore_case,
        } => {
            if let Some(path) = field(of, names)? {
                let not = |regex| vec![(Key::Op("$not"), regex), (Key::Op("$ne"), Js::Null)];
                let tests = like(pattern, *ignore_case).into_iter().map(|regex| {
                    let test = match truth {
                        true => regex,
                        false => Js::Object(not(regex)),
                    };
                    on(path.clone(), test)
                });
                return Ok(match truth {
                    true => every(tests.collect()),
                    false => any(tests.collect()),
                });
            }
            return Ok(Js::op("$expr", boolean(c, truth, names)?));
        }
        CondKind::Between { .. } | CondKind::In(..) => {
            return Ok(Js::op("$expr", boolean(c, truth, names)?));
        }
    };
    let parts = all.iter().map(|c| filter(c, truth, names));
    let parts = parts.collect::<Result<Vec<_>, _>>()?;
    Ok(match is_and {
        true => every(parts),
        false => any(parts),
    })
}

/// A document of query for the documents where all of `parts` are true.
pub(super) fn filter_all(parts: &[&Cond], names: &Names<'_>) -> Result<Js, SqlError> {
    if let [part] = parts {
        return filter(part, true, names);
    }
    let parts = parts.iter().map(|part| filter(part, true, names));
    Ok(every(parts.collect::<Result<_, _>>()?))
}

/// The documents that all of `parts` find: one document when no key is in two of
/// them, as the second would take the place of the first. The expressions are all
/// in one.
pub(super) fn every(parts: Vec<Js>) -> Js {
    let (mut tests, mut expressions) = (Vec::new(), Vec::new());
    for part in opened("$and", parts) {
        let Js::Object(mut entries) = part else {
            continue;
        };
        if let Some(i) = entries.iter().position(|(key, _)| *key == Key::Op("$expr")) {
            expressions.push(entries.remove(i).1);
        }
        if !entries.is_empty() {
            tests.push(entries);
        }
    }
    if !expressions.is_empty() {
        let expression = joined("$and", expressions);
        tests.push(vec![(Key::Op("$expr"), expression)]);
    }
    let mut keys = HashSet::new();
    let is_one = tests.iter().flatten().all(|(key, _)| keys.insert(key));
    match is_one {
        true => Js::Object(tests.into_iter().flatten().collect()),
        false => Js::ops("$and", tests.into_iter().map(Js::Object).collect()),
    }
}

/// The documents that any of `parts` finds.
fn any(parts: Vec<Js>) -> Js {
    let is_expression = |part: &Js| match part {
        Js::Object(entries) => matches!(entries.as_slice(), [(Key::Op("$expr"), _)]),
        _ => false,
    };
    if !parts.iter().all(is_expression) {
        return joined("$or", parts);
    }
    let expressions = parts.into_iter().filter_map(|part| only_entry(part).ok());
    let expressions = expressions.map(|(_, js)| js).collect();
    Js::op("$expr", joined("$or", expressions))
}

/// `{path: test}`.
fn on(path: Vec<Name>, test: Js) -> Js {
    Js::Object(vec![(Key::Path(path), test)])
}

/// The path of `e` when it is a field of the document, or what a group has
/// [calculated](group::calculated).
fn field(e: &Expr, names: &Names<'_>) -> Result<Option<Vec<Name>>, SqlError> {
    let place = match &e.kind {
        ExprKind::Field(path) => Some(names.place(path, e.span)?),
        _ => group::calculated(e, names)?,
    };
    Ok(match place {
        Some(Place::Field(path)) => Some(path),
        Some(Place::Variable(..)) | None => None,
    })
}

/// Whether `e` is a field or a written value, which may be written many times.
fn is_short(e: &Expr, names: &Names<'_>) -> bool {
    let is_name = matches!(e.kind, ExprKind::Field(_)) || written(e).is_some();
    is_name || matches!(field(e, names), Ok(Some(_)))
}

fn compared(a: &Expr, op: Comparison, b: &Expr, names: &Names<'_>) -> Result<Js, SqlError> {
    let (a, op, b) = written_last(a, op, b);
    if let (Some(path), Some(value)) = (field(a, names)?, written(b)) {
        let test = match op {
            Comparison::Equal => value,
            Comparison::NotEqual => Js::ops("$nin", vec![value, Js::Null]),
            _ => Js::op(op.operator(), value),
        };
        return Ok(on(path, test));
    }
    Ok(Js::op("$expr", holds(a, op, b, names)?))
}

/// `of BETWEEN low AND high`, where `of` is [short](is_short).
fn between(
    of: &Expr,
    low: &Expr,
    high: &Expr,
    truth: bool,
    names: &Names<'_>,
) -> Result<Js, SqlError> {
    use Comparison::{Greater, GreaterOrEqual, Less, LessOrEqual};
    if !truth {
        let sides = vec![
            compared(of, Less, low, names)?,
            compared(of, Greater, high, names)?,
        ];
        return Ok(any(sides));
    }
    if let (Some(path), Some(low), Some(high)) = (field(of, names)?, written(low), written(high)) {
        let limits = vec![(Key::Op("$gte"), low), (Key::Op("$lte"), high)];
        return Ok(on(path, Js::Object(limits)));
    }
    Ok(every(vec![
        compared(of, GreaterOrEqual, low, names)?,
        compared(of, LessOrEqual, high, names)?,
    ]))
}

/// `of IN (list)`, where `of` is [short](is_short): the written values in one
/// test of the field, and a comparison for each of the others. Nothing when there
/// is none of either.
fn one_of(
    of: &Expr,
    list: &[Expr],
    truth: bool,
    names: &Names<'_>,
) -> Result<Option<Js>, SqlError> {
    let path = field(of, names)?;
    let mut parts = Vec::new();
    let mut others: Vec<&Expr> = list.iter().filter(|e| e.kind != ExprKind::Null).collect();
    if let Some(path) = path {
        let mut values: Vec<Js> = others.iter().filter_map(|e| written(e)).collect();
        others.retain(|e| written(e).is_none());
        if !values.is_empty() || others.is_empty() {
            let name = if truth { "$in" } else { "$nin" };
            if !truth {
                values.push(Js::Null);
            }
            parts.push(on(path, Js::ops(name, values)));
        }
    }
    let op = match truth {
        true => Comparison::Equal,
        false => Comparison::NotEqual,
    };
    for other in others {
        parts.push(compared(of, op, other, names)?);
    }
    Ok(match (parts.is_empty(), truth) {
        (true, _) => None,
        (false, true) => Some(any(parts)),
        (false, false) => Some(every(parts)),
    })
}

/// Any character. With `.` it would take a flag, which the shell drops.
const ANY: &str = r"[\s\S]";

/// The end of the text: `$` would take a line break after it.
const END: &str = r"(?![\s\S])";

/// The patterns that a text matches, all of them, when `LIKE 'pattern'` is true of it:
/// `%` is any text and `_` any character.
///
/// The server gives up a search of more than 200 thousand steps, and says that
/// there is no match or ends the query. So a `%` before the part that ends the text
/// takes as much as it can, and finds the end at once; any other takes as little as
/// it can, one step a character up to the next part. As the first of these is slow in
/// a text that does not have that end, the end is a pattern of its own, before the
/// whole one: it is looked for in no time.
fn like(pattern: &str, ignore_case: bool) -> Vec<Js> {
    let mut source = String::new();
    // Where the part after the last `%` in the middle starts.
    let mut last_part = None;
    let (mut any_before, mut is_first) = (false, true);
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '%' {
            any_before = true;
            continue;
        }
        // The start is anywhere after a first `%`, with nothing to say so.
        match (is_first, any_before) {
            (true, false) => source.push('^'),
            (false, true) => {
                source.push_str(ANY);
                source.push_str("*?");
                last_part = Some(source.len());
            }
            _ => {}
        }
        (any_before, is_first) = (false, false);
        let is_escaped = |next: &char| matches!(next, '%' | '_' | '\\');
        match c {
            '_' => source.push_str(ANY),
            '\\' => {
                let c = chars.next_if(is_escaped).unwrap_or(c);
                source.push_str(&regex_quote(&c.to_string()));
            }
            c => source.push_str(&regex_quote(&c.to_string())),
        }
    }
    if is_first {
        source.push('^');
    }
    let mut sources = Vec::new();
    if !any_before {
        source.push_str(END);
        if let Some(start) = last_part {
            sources.push(source[start..].to_string());
            // The `?` of `*?`.
            source.remove(start - 1);
        }
    }
    sources.push(source);
    let regex = |source| Js::Regex {
        source,
        ignore_case,
    };
    sources.into_iter().map(regex).collect()
}

// The form of an expression.

/// An expression that is true when `c` is, or when `c` is false if not `truth`;
/// for the rest, it is false.
pub(crate) fn boolean(c: &Cond, truth: bool, names: &Names<'_>) -> Result<Js, SqlError> {
    match &c.kind {
        CondKind::Not(of) => boolean(of, !truth, names),
        CondKind::And(all) | CondKind::Or(all) => {
            let parts = all.iter().map(|c| boolean(c, truth, names));
            let name = match matches!(c.kind, CondKind::And(_)) == truth {
                true => "$and",
                false => "$or",
            };
            Ok(joined(name, parts.collect::<Result<_, _>>()?))
        }
        CondKind::Compare(a, op, b) => {
            let op = if truth { *op } else { op.opposite() };
            let (a, op, b) = written_last(a, op, b);
            holds(a, op, b, names)
        }
        CondKind::Between { of, low, high } => holds_between(of, low, high, truth, names),
        CondKind::In(of, list) => holds_in(of, list, truth, names),
        CondKind::IsNull(of) => {
            let of = value(of, names)?;
            Ok(match truth {
                true => Js::ops("$lte", vec![of, Js::Null]),
                false => is_not_null(of),
            })
        }
        CondKind::Like {
            of,
            pattern,
            ignore_case,
        } => {
            let is_text = kind(of) == Some(Kind::Text);
            let guards = !truth && may_be_null(of);
            let regexes = like(pattern, *ignore_case);
            let used = used_again(!is_text || guards || regexes.len() > 1);
            Ok(bind(vec![(value(of, names)?, used)], names, |of| {
                let of = &of[0];
                // Of what is not a text it would be an error, and of `null` it is false.
                let check = (!is_text).then(|| Kind::Text.is_of(of.clone()));
                let matches = |input: Js, regex| {
                    let body = vec![(Key::Op("input"), input), (Key::Op("regex"), regex)];
                    Js::op("$regexMatch", Js::Object(body))
                };
                let matches = match (<[Js; 1]>::try_from(regexes), check) {
                    (Ok([regex]), None) => matches(of.clone(), regex),
                    (Ok([regex]), Some(check)) => {
                        let input = Js::ops("$cond", vec![check, of.clone(), Js::Null]);
                        matches(input, regex)
                    }
                    // `$and` stops at the first that is false.
                    (Err(regexes), check) => {
                        let all = regexes.into_iter().map(|regex| matches(of.clone(), regex));
                        all_of(check.into_iter().chain(all).collect())
                    }
                };
                if truth {
                    return matches;
                }
                let guard = guards.then(|| is_not_null(of.clone()));
                let not = Js::op("$not", matches);
                all_of(guard.into_iter().chain([not]).collect())
            }))
        }
    }
}

fn used_again(again: bool) -> Used {
    match again {
        true => Used::Again,
        false => Used::Once,
    }
}

/// A side of a comparison, with what is known of it.
struct Side {
    js: Js,
    kind: Option<Kind>,
    may_be_null: bool,
}

fn side(e: &Expr, names: &Names<'_>) -> Result<Side, SqlError> {
    Ok(Side {
        js: value(e, names)?,
        kind: kind(e),
        may_be_null: may_be_null(e),
    })
}

/// What has to be true of a side for a comparison to count.
#[derive(Clone, Copy)]
enum Guard {
    NotNull,
    Is(Kind),
}

impl Guard {
    fn of(self, value: &Js) -> Js {
        match self {
            Guard::NotNull => is_not_null(value.clone()),
            Guard::Is(kind) => kind.is_of(value.clone()),
        }
    }
}

/// The guards of the sides of `a op b`.
///
/// `<` and the others like it compare a value only with one of its type, when the
/// type of a side is known. Two sides that are equal are both `NULL` or none is.
fn guards(a: &Side, op: Comparison, b: &Side) -> [Option<Guard>; 2] {
    let is_equality = matches!(op, Comparison::Equal | Comparison::NotEqual);
    if op == Comparison::Equal && !(a.may_be_null && b.may_be_null) {
        return [None, None];
    }
    [(a, b), (b, a)].map(|(this, other)| match other.kind {
        Some(kind) if !is_equality && this.kind != Some(kind) => Some(Guard::Is(kind)),
        _ => this.may_be_null.then_some(Guard::NotNull),
    })
}

/// What has to be true for `a op b` to be: the `guards`, once each, and the
/// comparison.
fn tests(a: &Js, op: Comparison, b: &Js, guards: [Option<Guard>; 2]) -> Vec<Js> {
    let guards = [a, b].into_iter().zip(guards);
    let guards = guards.filter_map(|(side, guard)| Some(guard?.of(side)));
    let compared = Js::ops(op.operator(), vec![a.clone(), b.clone()]);
    guards.chain([compared]).collect()
}

/// Whether `a op b` is true.
fn holds(a: &Expr, op: Comparison, b: &Expr, names: &Names<'_>) -> Result<Js, SqlError> {
    let (a, b) = (side(a, names)?, side(b, names)?);
    let guards = guards(&a, op, &b);
    let sides = [a.js, b.js].into_iter().zip(guards);
    let sides = sides.map(|(js, guard)| (js, used_again(guard.is_some())));
    Ok(bind(sides.collect(), names, |sides| {
        all_of(tests(&sides[0], op, &sides[1], guards))
    }))
}

fn holds_between(
    of: &Expr,
    low: &Expr,
    high: &Expr,
    truth: bool,
    names: &Names<'_>,
) -> Result<Js, SqlError> {
    let ops = match truth {
        true => [Comparison::GreaterOrEqual, Comparison::LessOrEqual],
        false => [Comparison::Less, Comparison::Greater],
    };
    let (of, low, high) = (side(of, names)?, side(low, names)?, side(high, names)?);
    let (of_low, of_high) = (guards(&of, ops[0], &low), guards(&of, ops[1], &high));
    let sides = vec![
        (of.js, Used::Again),
        (low.js, used_again(of_low[1].is_some())),
        (high.js, used_again(of_high[1].is_some())),
    ];
    Ok(bind(sides, names, |sides| {
        let low = tests(&sides[0], ops[0], &sides[1], of_low);
        let high = tests(&sides[0], ops[1], &sides[2], of_high);
        if !truth {
            return joined("$or", vec![all_of(low), all_of(high)]);
        }
        joined("$and", low.into_iter().chain(high).collect())
    }))
}

fn holds_in(of: &Expr, list: &[Expr], truth: bool, names: &Names<'_>) -> Result<Js, SqlError> {
    // A written `NULL` is equal to nothing.
    let list = list.iter().filter(|e| e.kind != ExprKind::Null);
    let (values, others): (Vec<_>, Vec<_>) = list.partition(|e| written(e).is_some());
    let values = values.into_iter().map(|e| value(e, names));
    let values = values.collect::<Result<Vec<_>, _>>()?;
    let of = side(of, names)?;
    let op = match truth {
        true => Comparison::Equal,
        false => Comparison::NotEqual,
    };
    let of_guard = !truth && of.may_be_null;
    let is_once = others.is_empty() && !of_guard;
    let mut sides = Vec::with_capacity(others.len());
    let mut other_guards = Vec::with_capacity(others.len());
    for other in others {
        let other = side(other, names)?;
        let mut guards = guards(&of, op, &other);
        if !truth {
            // It is there once for all.
            guards[0] = None;
        }
        other_guards.push(guards);
        sides.push((other.js, Used::Again));
    }
    sides.insert(0, (of.js, used_again(!is_once)));
    Ok(bind(sides, names, |sides| {
        let (of, others) = (&sides[0], &sides[1..]);
        let mut parts = Vec::new();
        if of_guard {
            parts.push(is_not_null(of.clone()));
        }
        if !values.is_empty() || others.is_empty() {
            let is_in = Js::ops("$in", vec![of.clone(), Js::Array(values)]);
            parts.push(match truth {
                true => is_in,
                false => Js::op("$not", is_in),
            });
        }
        for (other, guards) in others.iter().zip(other_guards) {
            let tests = tests(of, op, other, guards);
            match truth {
                true => parts.push(all_of(tests)),
                false => parts.extend(tests),
            }
        }
        joined(if truth { "$or" } else { "$and" }, parts)
    }))
}

/// The most levels of JavaScript of a value that goes inside its condition of a
/// `CASE x WHEN`, which has up to ten around it. A `CASE` in the value of another,
/// and so on, would not fit in what the engine takes.
const MAX_WHEN_LEVELS: usize = 24;

/// What `body` makes of the conditions that `of` is equal to each of `values`, in
/// their order. `of` is calculated once, and each value inside its condition: the
/// server gets to it only when the ones before are false. A value with more than
/// [`MAX_WHEN_LEVELS`] is calculated before them all.
pub(super) fn each_equal<'t>(
    of: &Expr,
    values: impl Iterator<Item = &'t Expr>,
    names: &Names<'_>,
    body: impl FnOnce(Vec<Js>) -> Js,
) -> Result<Js, SqlError> {
    let of = side(of, names)?;
    let (mut sides, mut guards) = (Vec::new(), Vec::new());
    for value in values {
        let value = side(value, names)?;
        // What is equal to a value that is not `NULL` is not one either.
        let needs_guard = of.may_be_null && value.may_be_null;
        guards.push([needs_guard.then_some(Guard::NotNull), None]);
        let is_deep = value.js.levels() > MAX_WHEN_LEVELS;
        sides.push((value.js, used_again(is_deep)));
    }
    let again = guards.len() > 1 || guards.iter().any(|guards| guards[0].is_some());
    sides.insert(0, (of.js, used_again(again)));
    Ok(bind(sides, names, |sides| {
        let pairs = sides[1..].iter().zip(guards);
        let equal = |(value, guards)| all_of(tests(&sides[0], Comparison::Equal, value, guards));
        body(pairs.map(equal).collect())
    }))
}

#[cfg(test)]
mod tests;
