//! Expressions: what gives a value for a document.
//!
//! In SQL a function of a `NULL` is `NULL`. Most operators of the server do the
//! same, of a missing field too; the ones that do not have a guard,
//! `{$gt: [value, null]}`: in the order of the server only `null` and what is
//! missing are not greater than `null`.
//!
//! No value is written twice, or one inside another would double the text at
//! every level: a [`Used::Again`] one that is more than a field goes into a
//! variable. Every level of the tree becomes at most six of JavaScript, and most
//! become two or three, so that the deepest tree fits in what the engine takes.

use super::ast::{Aggregate, Expr, ExprKind, Function, Name, Node, Term, Type, Unit};
use super::error::{SqlError, SqlErrorKind};
use super::js::{Js, Key};
use super::names::{variable, Names, Place};
use super::{cond, group, words};

/// The type of a value, when it is known without a document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Bool,
    Number,
    Text,
    Date,
    ObjectId,
    Uuid,
}

impl Kind {
    /// Whether `value` is of this type; never of a `null` nor of what is missing.
    pub(super) fn is_of(self, value: Js) -> Js {
        let name = match self {
            Kind::Number => return Js::op("$isNumber", value),
            Kind::Bool => "bool",
            Kind::Text => "string",
            Kind::Date => "date",
            Kind::ObjectId => "objectId",
            Kind::Uuid => "binData",
        };
        let type_of = Js::op("$type", value);
        Js::ops("$eq", vec![type_of, Js::Str(name.into())])
    }
}

/// The type of what `e` gives when it is not `NULL`, if it is the same for every
/// document.
pub(crate) fn kind(e: &Expr) -> Option<Kind> {
    use Function::{
        Abs, Ceil, Coalesce, CurrentDate, Floor, Length, Lower, Now, NullIf, Round, Substring,
        Trim, Upper,
    };
    Some(match &e.kind {
        ExprKind::Null | ExprKind::Field(_) => return None,
        ExprKind::Aggregate(Aggregate::Min(of) | Aggregate::Max(of)) => return kind(of),
        ExprKind::Bool(_) => Kind::Bool,
        ExprKind::Int(_)
        | ExprKind::Double(_)
        | ExprKind::Neg(_)
        | ExprKind::Mul(_)
        | ExprKind::Div(..)
        | ExprKind::Rem(..)
        | ExprKind::Extract(..)
        | ExprKind::Aggregate(_) => Kind::Number,
        ExprKind::Text(_) | ExprKind::Concat(_) => Kind::Text,
        ExprKind::Date(_) | ExprKind::Shift { .. } | ExprKind::DateTrunc(..) => Kind::Date,
        ExprKind::ObjectId(_) => Kind::ObjectId,
        ExprKind::Uuid(_) => Kind::Uuid,
        ExprKind::Add(terms) => return sum_kind(terms).ok()?,
        ExprKind::Case {
            branches,
            otherwise,
        } => {
            let values = branches.iter().map(|(_, then)| then);
            return kind_of_all(values.chain(otherwise.as_deref()));
        }
        ExprKind::CaseOf {
            branches,
            otherwise,
            ..
        } => {
            let values = branches.iter().map(|(_, then)| then);
            return kind_of_all(values.chain(otherwise.as_deref()));
        }
        ExprKind::Cast(_, to) => match to {
            Type::Int | Type::BigInt | Type::Double | Type::Decimal => Kind::Number,
            Type::Text => Kind::Text,
            Type::Date | Type::Timestamp => Kind::Date,
        },
        ExprKind::Call(function, args) => match function {
            Coalesce => return kind_of_all(args),
            NullIf => return kind(&args[0]),
            Lower | Upper | Trim | Substring => Kind::Text,
            Length | Abs | Round | Ceil | Floor => Kind::Number,
            Now | CurrentDate => Kind::Date,
        },
    })
}

/// The type that all of `values` have; a written `NULL` has any.
fn kind_of_all<'t>(values: impl IntoIterator<Item = &'t Expr>) -> Option<Kind> {
    let mut known = values
        .into_iter()
        .filter(|e| e.kind != ExprKind::Null)
        .map(kind);
    let first = known.next()??;
    known.all(|k| k == Some(first)).then_some(first)
}

/// The type of a sum, or the term of it that would count as milliseconds of a
/// date. What is added to a date can only be a number: the server takes no two
/// dates. What is subtracted from one may be another date.
fn sum_kind(terms: &[Term]) -> Result<Option<Kind>, &Expr> {
    let is_null = |e: &Expr| e.kind == ExprKind::Null;
    let mut sum = kind(terms[0].of());
    for (i, term) in terms.iter().enumerate().skip(1) {
        let this = kind(term.of());
        let is_plus = matches!(term, Term::Plus(_));
        sum = match (sum, this) {
            (Some(Kind::Date), _) if is_plus && is_null(term.of()) => sum,
            (Some(Kind::Date), Some(Kind::Date)) if !is_plus => Some(Kind::Number),
            (Some(Kind::Date), _) if is_plus || this == Some(Kind::Number) => {
                return Err(term.of());
            }
            (_, Some(Kind::Date)) if is_plus || sum == Some(Kind::Number) => {
                let mut before = terms[..i].iter().map(Term::of);
                match before.find(|e| !is_null(e)) {
                    Some(other) => return Err(other),
                    None => this,
                }
            }
            (Some(Kind::Number), Some(Kind::Number)) => sum,
            _ => None,
        };
    }
    Ok(sum)
}

/// Whether `e` may be `NULL` for some document.
pub(crate) fn may_be_null(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Null
        | ExprKind::Field(_)
        | ExprKind::Aggregate(Aggregate::Avg(_) | Aggregate::Min(_) | Aggregate::Max(_))
        | ExprKind::Case { .. }
        | ExprKind::CaseOf { .. }
        | ExprKind::Call(Function::NullIf, _) => true,
        // A count is a number, and so is the server's sum of nothing.
        ExprKind::Aggregate(_) => false,
        ExprKind::Call(Function::Coalesce, args) => args.iter().all(may_be_null),
        // The rest is `NULL` only of a `NULL`.
        other => other.children().into_iter().any(|child| match child {
            Node::Expr(e) => may_be_null(e),
            Node::Cond(_) => true,
        }),
    }
}

/// `{$gt: [value, null]}`: whether `value` is not `NULL`.
pub(super) fn is_not_null(value: Js) -> Js {
    Js::ops("$gt", vec![value, Js::Null])
}

/// The conditions `all` at once.
pub(super) fn all_of(mut all: Vec<Js>) -> Js {
    match all.len() {
        1 => all.remove(0),
        _ => Js::ops("$and", all),
    }
}

/// How many times the text of a value is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Used {
    Once,
    Again,
}

/// What `body` makes of `values`, where each one of [`Used::Again`] that is more
/// than a field or a written value is a variable.
pub(super) fn bind(
    values: Vec<(Js, Used)>,
    names: &Names<'_>,
    body: impl FnOnce(Vec<Js>) -> Js,
) -> Js {
    let mut variables = Vec::new();
    let mut bound = |(value, used): (Js, Used)| {
        if used == Used::Once || value.levels() == 0 {
            return value;
        }
        let n = names.new_variable();
        variables.push((Key::Internal("v", n), value));
        variable(n, Vec::new())
    };
    let body = body(values.into_iter().map(&mut bound).collect());
    if variables.is_empty() {
        return body;
    }
    let vars = (Key::Op("vars"), Js::Object(variables));
    Js::op("$let", Js::Object(vec![vars, (Key::Op("in"), body)]))
}

/// What `body` makes of the values of `args`, or `null` when one of them is.
/// `body` has the first one as many times as `first` says, and the others once.
fn unless_null(
    args: &[Expr],
    first: Used,
    names: &Names<'_>,
    body: impl FnOnce(Vec<Js>) -> Js,
) -> Result<Js, SqlError> {
    let guarded: Vec<bool> = args.iter().map(may_be_null).collect();
    let mut values = Vec::with_capacity(args.len());
    for (i, arg) in args.iter().enumerate() {
        let used = match guarded[i] || (i == 0 && first == Used::Again) {
            true => Used::Again,
            false => Used::Once,
        };
        values.push((value(arg, names)?, used));
    }
    Ok(bind(values, names, |values| {
        let guards = values.iter().zip(guarded).filter(|(_, guarded)| *guarded);
        let guards: Vec<_> = guards.map(|(v, _)| is_not_null(v.clone())).collect();
        if guards.is_empty() {
            return body(values);
        }
        Js::ops("$cond", vec![all_of(guards), body(values), Js::Null])
    }))
}

/// `e` when it is a written value, as a document of query has it.
pub(super) fn written(e: &Expr) -> Option<Js> {
    let call = |name, text: String| Js::Call(name, vec![Js::Str(text)]);
    Some(match &e.kind {
        ExprKind::Bool(b) => Js::Bool(*b),
        ExprKind::Int(n) => Js::Int(*n),
        ExprKind::Double(n) => Js::Double(*n),
        ExprKind::Text(text) => Js::Str(text.clone()),
        ExprKind::Date(date) => {
            let name = match date.is_iso_date() {
                true => "ISODate",
                false => "new Date",
            };
            call(name, date.to_string())
        }
        ExprKind::ObjectId(id) => call("ObjectId", id.clone()),
        ExprKind::Uuid(id) => call("UUID", id.clone()),
        _ => return None,
    })
}

const NUMBER_LONG: &str = "NumberLong";

/// Whether `js`, alone in a `$project`, would say to keep a field or to leave it
/// out.
pub(super) fn is_a_choice(js: &Js) -> bool {
    match js {
        Js::Int(_) | Js::Double(_) | Js::Bool(_) => true,
        Js::Call(name, _) => *name == NUMBER_LONG,
        _ => false,
    }
}

/// The value of `e` when nothing in it is to be read: it is what the group has
/// [calculated](group::calculated), or, in an `ORDER BY`, the expression of a column,
/// where a name is what it is in the column. A name alone is the one of a column.
pub(super) fn whole(e: &Expr, names: &Names<'_>) -> Result<Option<Js>, SqlError> {
    let is_name = matches!(&e.kind, ExprKind::Field(path) if path.len() == 1);
    let is_plain = is_name || e.kind == ExprKind::Null || written(e).is_some();
    if !is_plain && !names.expressions().is_empty() {
        let js = value(e, &names.of_fields()).ok();
        let js = js.filter(|js| names.expressions().get(&js.to_string()).is_some());
        if js.is_some() {
            return Ok(js);
        }
    }
    Ok(group::calculated(e, names)?.map(Place::value))
}

/// The value of the first [parts](Expr::parts) of `e`, as many as there are with one
/// that is known as a [whole], and how many they are: `a + b` in `a + b + c`.
fn start(e: &Expr, names: &Names<'_>) -> Option<(Js, usize)> {
    let known = names.known_parts(e.parts()?);
    known.into_iter().find_map(|n| {
        let js = whole(&e.start(n)?, names).ok()??;
        Some((js, n))
    })
}

/// Gives to `visit` each path that is [read](Names::place) for the value of `node`, out
/// of the aggregates: none of what is known as a [whole].
pub(super) fn paths_read<'e>(node: Node<'e>, names: &Names<'_>, visit: &mut dyn FnMut(&'e [Name])) {
    let mut known = 0;
    if let Node::Expr(e) = node {
        if matches!(e.kind, ExprKind::Aggregate(_)) || !matches!(whole(e, names), Ok(None)) {
            return;
        }
        if let ExprKind::Field(path) = &e.kind {
            visit(path);
        }
        known = start(e, names).map_or(0, |(_, n)| n);
    }
    for child in node.children().into_iter().skip(known) {
        paths_read(child, names, visit);
    }
}

/// The value of `e`, as an expression of the server: the [whole] of it, or what its
/// parts make.
pub(crate) fn value(e: &Expr, names: &Names<'_>) -> Result<Js, SqlError> {
    if let Some(js) = whole(e, names)? {
        return Ok(js);
    }
    let of = |e: &Expr| value(e, names);
    let parts = |all: &[Expr]| -> Result<Vec<Js>, SqlError> {
        let (first, n) = start(e, names).unzip();
        let rest = all[n.unwrap_or(0)..].iter().map(of);
        first.into_iter().map(Ok).chain(rest).collect()
    };
    Ok(match &e.kind {
        ExprKind::Field(path) => names.place(path, e.span)?.value(),
        ExprKind::Neg(a) => Js::ops("$multiply", vec![of(a)?, Js::Int(-1)]),
        ExprKind::Add(terms) => sum(terms, start(e, names), names)?,
        ExprKind::Mul(factors) => Js::ops("$multiply", parts(factors)?),
        ExprKind::Div(a, b) => Js::ops("$divide", vec![of(a)?, of(b)?]),
        ExprKind::Rem(a, b) => Js::ops("$mod", vec![of(a)?, of(b)?]),
        ExprKind::Concat(all) => Js::ops("$concat", parts(all)?),
        ExprKind::Shift {
            date,
            back,
            count,
            unit,
        } => {
            let name = if *back { "$dateSubtract" } else { "$dateAdd" };
            let shift = vec![
                (Key::Op("startDate"), of(date)?),
                (Key::Op("unit"), Js::Str(unit_name(*unit).into())),
                (Key::Op("amount"), Js::Int(i64::from(*count))),
            ];
            Js::op(name, Js::Object(shift))
        }
        ExprKind::Case {
            branches,
            otherwise,
        } => {
            let when =
                |(when, then): &(_, Expr)| Ok((cond::boolean(when, true, names)?, of(then)?));
            let branches = branches.iter().map(when).collect::<Result<_, SqlError>>()?;
            choice(branches, otherwise.as_deref().map(of).transpose()?)
        }
        ExprKind::CaseOf {
            of: tested,
            branches,
            otherwise,
        } => {
            let thens = branches.iter().map(|(_, then)| of(then));
            let thens = thens.collect::<Result<Vec<_>, _>>()?;
            let otherwise = otherwise.as_deref().map(of).transpose()?;
            let whens = branches.iter().map(|(when, _)| when);
            cond::each_equal(tested, whens, names, |whens| {
                choice(whens.into_iter().zip(thens).collect(), otherwise)
            })?
        }
        ExprKind::Cast(a, to) => cast(a, *to, names)?,
        ExprKind::Extract(unit, a) => match part_of_date(*unit) {
            Some(name) => Js::op(name, of(a)?),
            None => {
                let refused = |p| SqlErrorKind::Unit(p, words::EXTRACT_UNITS);
                return Err(names.refusal(refused, e.span));
            }
        },
        ExprKind::DateTrunc(unit, a) => truncated(of(a)?, *unit),
        ExprKind::Call(function, args) => call(*function, args, names)?,
        // Of a document there is only the value inside another one.
        ExprKind::Aggregate(_) => {
            return Err(names.refusal(SqlErrorKind::NestedAggregate, e.span));
        }
        // Without this it would be a field.
        ExprKind::Text(text) if text.starts_with('$') => Js::op("$literal", Js::Str(text.clone())),
        // As a plain number it would be a double, and a sum of integers would lose
        // the last digits.
        ExprKind::Int(n) if i32::try_from(*n).is_err() => {
            Js::Call(NUMBER_LONG, vec![Js::Str(n.to_string())])
        }
        ExprKind::Null
        | ExprKind::Bool(_)
        | ExprKind::Int(_)
        | ExprKind::Double(_)
        | ExprKind::Text(_)
        | ExprKind::Date(_)
        | ExprKind::ObjectId(_)
        | ExprKind::Uuid(_) => written(e).unwrap_or(Js::Null),
    })
}

/// The value of the first of `branches` whose condition holds, or `otherwise`.
fn choice(mut branches: Vec<(Js, Js)>, otherwise: Option<Js>) -> Js {
    let otherwise = otherwise.unwrap_or(Js::Null);
    if branches.len() == 1 {
        let (when, then) = branches.remove(0);
        return Js::ops("$cond", vec![when, then, otherwise]);
    }
    let branch = |(when, then)| Js::Object(vec![(Key::Op("case"), when), (Key::Op("then"), then)]);
    let branches = Js::Array(branches.into_iter().map(branch).collect());
    let body = vec![
        (Key::Op("branches"), branches),
        (Key::Op("default"), otherwise),
    ];
    Js::op("$switch", Js::Object(body))
}

/// The most levels of JavaScript that a sum takes with one operator inside
/// another, when it has more than two of them.
const MAX_SUM_LEVELS: usize = 16;

/// The sum of `terms`, one after the other from the left, as in SQL: in another
/// order the last digit may change, and a date may not have a number to go with.
/// `first` is the value of the first ones, and how many they are, when it is known.
fn sum(terms: &[Term], first: Option<(Js, usize)>, names: &Names<'_>) -> Result<Js, SqlError> {
    if let Err(number) = sum_kind(terms) {
        return Err(names.refusal(SqlErrorKind::DateAndNumber, number.span));
    }
    let mut values = Vec::with_capacity(terms.len());
    let (first, known) = first.unzip();
    values.extend(first.map(|js| (false, js)));
    for term in &terms[known.unwrap_or(0)..] {
        let is_minus = matches!(term, Term::Minus(_));
        values.push((is_minus, value(term.of(), names)?));
    }
    // An operator for each run of `+`, and for each `-`. The first one, which has
    // two terms, is inside all of the others.
    let mut operators = 0;
    let mut holders = vec![1];
    for i in 1..values.len() {
        operators += usize::from(i == 1 || values[i].0 || values[i - 1].0);
        holders.push(operators);
    }
    let each = values.iter().zip(holders);
    let levels = each.map(|((_, js), holder)| js.levels() + 2 * (operators + 1 - holder));
    let too_deep = levels.max() > Some(MAX_SUM_LEVELS);
    let mut values = values.into_iter();
    let (_, mut sum) = values.next().unwrap_or((false, Js::Null));
    if operators > 2 && too_deep {
        return Ok(sum_in_a_list(sum, values.collect()));
    }
    let mut run = Vec::new();
    for (is_minus, value) in values {
        if !is_minus {
            run.push(value);
            continue;
        }
        sum = Js::ops("$subtract", vec![added(sum, &mut run), value]);
    }
    Ok(added(sum, &mut run))
}

/// `sum` and then each of `run`, which is left empty.
fn added(sum: Js, run: &mut Vec<Js>) -> Js {
    if run.is_empty() {
        return sum;
    }
    let mut all = vec![sum];
    all.append(run);
    Js::ops("$add", all)
}

/// `sum` with each of `values`, to subtract or not, in the same levels however
/// many they are.
fn sum_in_a_list(sum: Js, values: Vec<(bool, Js)>) -> Js {
    let variable = |name| Js::Var(name, Vec::new());
    let (sum_so_far, this) = (|| variable("value"), || variable("this"));
    let (list, step) = if values.iter().all(|(is_minus, _)| *is_minus) {
        let list = values.into_iter().map(|(_, value)| value).collect();
        (list, vec![sum_so_far(), this()])
    } else {
        // Each one is what to add and what to subtract: a zero changes nothing.
        let pair = |(is_minus, value)| match is_minus {
            true => Js::Array(vec![Js::Int(0), value]),
            false => Js::Array(vec![value, Js::Int(0)]),
        };
        let plus = Js::ops("$add", vec![sum_so_far(), Js::op("$first", this())]);
        let list = values.into_iter().map(pair).collect();
        (list, vec![plus, Js::op("$last", this())])
    };
    let body = vec![
        (Key::Op("input"), Js::Array(list)),
        (Key::Op("initialValue"), sum),
        (Key::Op("in"), Js::ops("$subtract", step)),
    ];
    Js::op("$reduce", Js::Object(body))
}

fn cast(a: &Expr, to: Type, names: &Names<'_>) -> Result<Js, SqlError> {
    let js = value(a, names)?;
    let to_date = |js| match kind(a) {
        Some(Kind::Date) => js,
        _ => Js::op("$toDate", js),
    };
    let name = match to {
        Type::Int => "$toInt",
        Type::BigInt => "$toLong",
        Type::Double => "$toDouble",
        Type::Decimal => "$toDecimal",
        Type::Text => "$toString",
        Type::Timestamp => return Ok(to_date(js)),
        Type::Date => return Ok(truncated(to_date(js), Unit::Day)),
    };
    Ok(Js::op(name, js))
}

/// The start of the `unit` that `date` is in. A week starts on Monday.
fn truncated(date: Js, unit: Unit) -> Js {
    let mut body = vec![
        (Key::Op("date"), date),
        (Key::Op("unit"), Js::Str(unit_name(unit).into())),
    ];
    if unit == Unit::Week {
        body.push((Key::Op("startOfWeek"), Js::Str("monday".into())));
    }
    Js::op("$dateTrunc", Js::Object(body))
}

/// `{name: value}`, of the first of `values`.
fn of_first(name: &'static str, values: Vec<Js>) -> Js {
    Js::op(name, values.into_iter().next().unwrap_or(Js::Null))
}

/// The value of `function`, which has as many `args` as it takes.
fn call(function: Function, args: &[Expr], names: &Names<'_>) -> Result<Js, SqlError> {
    let of = |i: usize| value(&args[i], names);
    let now = || Js::Var("NOW", Vec::new());
    Ok(match function {
        Function::Coalesce if args.len() == 1 => of(0)?,
        Function::Coalesce => {
            let all = args.iter().map(|a| value(a, names));
            Js::ops("$ifNull", all.collect::<Result<_, _>>()?)
        }
        Function::NullIf => {
            let values = vec![(of(0)?, Used::Again), (of(1)?, Used::Once)];
            bind(values, names, |ab| {
                let a = ab[0].clone();
                Js::ops("$cond", vec![Js::ops("$eq", ab), Js::Null, a])
            })
        }
        Function::Lower => unless_null(args, Used::Once, names, |a| of_first("$toLower", a))?,
        Function::Upper => unless_null(args, Used::Once, names, |a| of_first("$toUpper", a))?,
        Function::Length => unless_null(args, Used::Once, names, |a| of_first("$strLenCP", a))?,
        Function::Trim => {
            let body = vec![
                (Key::Op("input"), of(0)?),
                (Key::Op("chars"), Js::Str(" ".into())),
            ];
            Js::op("$trim", Js::Object(body))
        }
        Function::Substring => {
            if matches!(args[1].kind, ExprKind::Int(n) if n < 1) {
                return Err(names.refusal(SqlErrorKind::SubstringStart, args[1].span));
            }
            // With no count, the text says how many are left.
            let text = match args.len() {
                2 => Used::Again,
                _ => Used::Once,
            };
            unless_null(args, text, names, |mut a| {
                // The server counts from zero.
                a[1] = match a[1] {
                    Js::Int(n) => Js::Int(n - 1),
                    ref start => Js::ops("$subtract", vec![start.clone(), Js::Int(1)]),
                };
                if a.len() == 2 {
                    a.push(Js::op("$strLenCP", a[0].clone()));
                }
                Js::ops("$substrCP", a)
            })?
        }
        Function::Abs => Js::op("$abs", of(0)?),
        Function::Round if args.len() == 2 => Js::ops("$round", vec![of(0)?, of(1)?]),
        Function::Round => Js::op("$round", of(0)?),
        Function::Ceil => Js::op("$ceil", of(0)?),
        Function::Floor => Js::op("$floor", of(0)?),
        Function::Now => now(),
        Function::CurrentDate => truncated(now(), Unit::Day),
    })
}

/// The name that the server gives to `unit`.
fn unit_name(unit: Unit) -> &'static str {
    match unit {
        Unit::Second => "second",
        Unit::Minute => "minute",
        Unit::Hour => "hour",
        Unit::Day => "day",
        Unit::Week => "week",
        Unit::Month => "month",
        Unit::Quarter => "quarter",
        Unit::Year => "year",
    }
}

/// The operator that gives the `unit` of a date. There is none for a week nor for
/// a quarter, which databases count in different ways: the reading refuses them.
fn part_of_date(unit: Unit) -> Option<&'static str> {
    Some(match unit {
        Unit::Second => "$second",
        Unit::Minute => "$minute",
        Unit::Hour => "$hour",
        Unit::Day => "$dayOfMonth",
        Unit::Month => "$month",
        Unit::Year => "$year",
        Unit::Week | Unit::Quarter => return None,
    })
}

#[cfg(test)]
mod tests;
