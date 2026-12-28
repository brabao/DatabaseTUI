//! The position of the cursor inside the arguments of a call of the shell.
//!
//! [`at`] walks back from the cursor to the `(` of the call it is in, keeping the path of
//! keys and indexes, and then reads that path from the call inwards: the method says what
//! its argument is (a filter, an update, a pipeline...), each key what its value is. A path
//! it does not know ends in `None`, and the cursor gets what it gets outside a call.

use crate::lang::token::{Token, TokenKind};
use crate::mongo::operators;

use super::context::{method, value, CollRef, Place, Value, MAX_CHAIN};
use super::documents::{entries, key, string_of, Documents};

/// What [`at`] finds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Argument {
    /// The collection of the documents there.
    pub(super) coll: CollRef,
    /// What the position takes.
    pub(super) place: Place,
    /// See [`Context::extra_fields`](super::Context::extra_fields).
    pub(super) extra_fields: Vec<String>,
    /// See [`Context::source_fields`](super::Context::source_fields).
    pub(super) source_fields: bool,
    /// See [`Context::names_only`](super::Context::names_only).
    pub(super) names_only: bool,
    /// Whether the cursor is where a key goes (else in a string that is a value).
    pub(super) at_key: bool,
}

/// What fits at the end of the significant tokens `toks` of a statement, inside the arguments
/// of a call: a key, or a string when `quoted`, of which `prefix` is typed. `None` when the
/// position is not one of a [`Place`], or not certain.
pub(super) fn at(src: &str, toks: &[Token], quoted: bool, prefix: &str) -> Option<Argument> {
    let call = enclosing_call(src, toks)?;
    let at_key = call.levels.last().is_some_and(Level::at_key);
    if !quoted && !at_key {
        return None;
    }
    let (receiver, name) = method(src, &toks[..call.open])?;
    let (coll, on) = match value(src, receiver, 0) {
        Value::Database { database } => {
            let name = String::new();
            (CollRef { database, name }, Receiver::Database)
        }
        Value::Collection(coll) => (coll, Receiver::Collection),
        // The cursor of `aggregate` has no method that takes fields.
        Value::Cursor {
            aggregate: false,
            coll: Some(coll),
        } => (coll, Receiver::Cursor),
        Value::Unknown | Value::Cursor { .. } => return None,
    };
    let mut path = Path {
        src,
        toks,
        prefix,
        docs: Documents::of(coll),
        names_only: false,
        update: false,
    };
    let place = path.argument(on, name, call.index, &call.levels)?;
    Some(Argument {
        coll: path.docs.coll,
        place,
        extra_fields: path.docs.named,
        source_fields: path.docs.source,
        names_only: path.names_only,
        at_key,
    })
}

/// What a method is called on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Receiver {
    Database,
    Collection,
    Cursor,
}

/// The call the cursor is in the arguments of.
struct Call<'s> {
    /// The index of its `(`.
    open: usize,
    /// The argument the cursor is in, from 0.
    index: usize,
    /// The objects and arrays between the `(` and the cursor, outermost first.
    levels: Vec<Level<'s>>,
}

/// An object or array literal open at the cursor.
struct Level<'s> {
    /// The index of its bracket.
    open: usize,
    /// The index where the entry or element with the cursor starts.
    entry: usize,
    /// An object (else an array).
    object: bool,
    /// In an object, the key whose value the cursor is in; `None` when it is where a key
    /// goes, which only the innermost level allows.
    key: Option<&'s str>,
}

impl Level<'_> {
    /// Whether the cursor is where a key of this object goes.
    fn at_key(&self) -> bool {
        self.object && self.key.is_none()
    }

    /// Whether the cursor is in the first entry or element.
    fn first(&self) -> bool {
        self.entry == self.open + 1
    }
}

/// The call around the end of `toks` with the literals open in it, read backwards once.
///
/// `None` when something else is open in between (a function, a block, a parenthesis, a
/// template), a bracket closes one of another kind, a key is computed, an argument is spread,
/// anything but a `:` comes right before the cursor or a literal, or more than [`MAX_CHAIN`]
/// literals are open.
fn enclosing_call<'s>(src: &'s str, toks: &[Token]) -> Option<Call<'s>> {
    let mut levels: Vec<Level<'s>> = Vec::new();
    // The brackets closed and not opened yet.
    let mut closed: Vec<&str> = Vec::new();
    // In the innermost bracket still open: where the part being read ends and its last entry
    // starts, and how many commas and whether a `...` were read.
    let mut end = toks.len();
    let mut entry = None;
    let mut commas = 0;
    let mut spread = false;
    for (i, t) in toks.iter().enumerate().rev() {
        let text = &src[t.start..t.end];
        match (t.kind, text) {
            (TokenKind::Punct, ")" | "]" | "}") => closed.push(text),
            (TokenKind::Punct, "(" | "[" | "{" | "${") => {
                if let Some(close) = closed.pop() {
                    if !matches!((text, close), ("(", ")") | ("[", "]") | ("{" | "${", "}")) {
                        return None;
                    }
                    continue;
                }
                let entry = entry.take().unwrap_or(i + 1);
                let before = &toks[entry..end];
                let key = match (text, before) {
                    ("(", []) if !spread => {
                        levels.reverse();
                        return Some(Call {
                            open: i,
                            index: commas,
                            levels,
                        });
                    }
                    ("[", []) => None,
                    ("{", []) if levels.is_empty() => None,
                    ("{", [name, colon]) if &src[colon.start..colon.end] == ":" => {
                        Some(key(src, name)?)
                    }
                    _ => return None,
                };
                if levels.len() == MAX_CHAIN {
                    return None;
                }
                levels.push(Level {
                    open: i,
                    entry,
                    object: text == "{",
                    key,
                });
                (end, commas, spread) = (i, 0, false);
            }
            (TokenKind::Punct, ",") if closed.is_empty() => {
                entry.get_or_insert(i + 1);
                commas += 1;
            }
            (TokenKind::Semicolon, _) if closed.is_empty() => return None,
            (TokenKind::Operator, "...") if closed.is_empty() => spread = true,
            _ => {}
        }
    }
    None
}

/// Reads a path of [`Level`]s from the call inwards. Each method takes the levels from the
/// value it reads to the cursor; none left means that the value is the cursor's string.
struct Path<'a> {
    src: &'a str,
    toks: &'a [Token],
    /// What is typed at the cursor.
    prefix: &'a str,
    /// The documents at the point read so far.
    docs: Documents,
    /// See [`Argument::names_only`].
    names_only: bool,
    /// Whether the pipeline is the change of an update, which takes only a few stages.
    update: bool,
}

impl Path<'_> {
    /// Argument `index` of method `name`.
    fn argument(
        &mut self,
        on: Receiver,
        name: &str,
        index: usize,
        levels: &[Level],
    ) -> Option<Place> {
        match (on, name, index) {
            (Receiver::Database, "getCollection", 0) => string(levels, Place::CollectionName),
            (Receiver::Database | Receiver::Collection, "aggregate", 0) => self.pipeline(levels),
            (Receiver::Cursor, "sort" | "project" | "projection", 0) => fields(levels),
            (
                Receiver::Collection,
                "find" | "findOne" | "count" | "countDocuments" | "updateOne" | "updateMany"
                | "deleteOne" | "deleteMany" | "replaceOne" | "findOneAndUpdate"
                | "findOneAndReplace" | "findOneAndDelete",
                0,
            )
            | (Receiver::Collection, "distinct", 1) => self.filter(levels),
            (Receiver::Collection, "find" | "findOne", 1)
            | (Receiver::Collection, "createIndex", 0) => fields(levels),
            (Receiver::Collection, "find" | "findOne", 2)
            | (Receiver::Collection, "findOneAndDelete", 1)
            | (Receiver::Collection, "findOneAndUpdate" | "findOneAndReplace", 2) => match levels {
                [options, rest @ ..] if matches!(options.key, Some("sort" | "projection")) => {
                    fields(rest)
                }
                _ => None,
            },
            (Receiver::Collection, "createIndexes", 0) => fields(element(levels)?),
            (Receiver::Collection, "updateOne" | "updateMany" | "findOneAndUpdate", 1) => {
                self.change(levels)
            }
            (Receiver::Collection, "insertOne", 0)
            | (Receiver::Collection, "replaceOne" | "findOneAndReplace", 1) => {
                self.names_only = true;
                fields(levels)
            }
            (Receiver::Collection, "insertMany", 0) => {
                self.names_only = true;
                fields(element(levels)?)
            }
            (Receiver::Collection, "distinct", 0) => string(levels, Place::FieldName),
            _ => None,
        }
    }

    /// A filter.
    fn filter(&self, levels: &[Level]) -> Option<Place> {
        let (top, rest) = levels.split_first()?;
        match top.key {
            None => top.at_key().then_some(Place::Filter),
            Some("$and" | "$or" | "$nor") => self.filter(element(rest)?),
            Some("$expr") => self.expression(rest, true),
            Some(name) if name.starts_with('$') => None,
            Some(_) => condition(rest),
        }
    }

    /// The change of an update: its operators, or a pipeline.
    fn change(&mut self, levels: &[Level]) -> Option<Place> {
        let (top, rest) = levels.split_first()?;
        if !top.object {
            self.update = true;
            return self.pipeline(levels);
        }
        match top.key {
            None => Some(Place::UpdateTop),
            Some(name) if !name.starts_with('$') => None,
            Some(name) => match rest {
                [field, value]
                    if field.key.is_some()
                        && value.at_key()
                        && !operators::modifiers(name).is_empty()
                        && self.only_operators_before(value) =>
                {
                    Some(Place::Modifiers(name.to_string()))
                }
                _ => fields(rest),
            },
        }
    }

    /// Whether the keys of the object `level` before the cursor are all operators: with any
    /// other, it is a plain document.
    fn only_operators_before(&self, level: &Level) -> bool {
        entries(self.src, &self.toks[level.open + 1..level.entry])
            .iter()
            .all(|(key, _)| key.starts_with('$'))
    }

    /// A pipeline: the documents run through the stages before the cursor's.
    fn pipeline(&mut self, levels: &[Level]) -> Option<Place> {
        let stage = element(levels)?;
        let list = levels.first()?;
        let before = &self.toks[list.open + 1..list.entry];
        self.docs.pass(self.src, before);
        let (top, rest) = stage.split_first()?;
        let Some(name) = top.key else {
            // A stage has one key.
            return (top.at_key() && top.first() && !self.update).then_some(Place::Stage);
        };
        self.stage(name, rest)
    }

    /// The value of stage `name`.
    fn stage(&mut self, name: &str, levels: &[Level]) -> Option<Place> {
        match name {
            "$match" => return self.filter(levels),
            "$sort" => return fields(levels),
            "$out" | "$merge" | "$unionWith" if levels.is_empty() => {
                return Some(Place::CollectionName);
            }
            "$unwind" if levels.is_empty() => return self.path(),
            // Its strings are fields, alone or in an array.
            "$unset" => {
                let levels = element(levels).unwrap_or(levels);
                return string(levels, Place::Fields);
            }
            "$sortByCount" | "$replaceWith" => return self.expression(levels, true),
            "$redact" | "$setWindowFields" | "$fill" => return self.string_expression(levels),
            _ => {}
        }
        let (top, rest) = levels.split_first()?;
        let Some(key) = top.key else {
            return match name {
                _ if !top.at_key() => None,
                "$project" | "$addFields" | "$set" => Some(Place::Fields),
                _ => (!operators::stage_keys(name).is_empty())
                    .then(|| Place::StageKeys(name.to_string())),
            };
        };
        match (name, key) {
            ("$project" | "$addFields" | "$set", _)
            | ("$group", "_id")
            | ("$bucket" | "$bucketAuto", "groupBy")
            | ("$replaceRoot", "newRoot")
            | ("$graphLookup", "startWith") => self.expression(rest, true),
            ("$group", _) => self.accumulator(rest),
            ("$bucket" | "$bucketAuto", "output") => {
                let (output, rest) = rest.split_first()?;
                output.key.and_then(|_| self.accumulator(rest))
            }
            ("$unwind", "path") => rest.is_empty().then(|| self.path())?,
            ("$lookup" | "$graphLookup", "from") | ("$merge", "into") | ("$unionWith", "coll") => {
                string(rest, Place::CollectionName)
            }
            ("$lookup", "localField") => string(rest, Place::FieldName),
            ("$lookup", "foreignField") => {
                self.enter(top, "from");
                string(rest, Place::FieldName)
            }
            ("$lookup", "let") => {
                let (vars, rest) = rest.split_first()?;
                vars.key.and_then(|_| self.expression(rest, true))
            }
            ("$lookup", "pipeline") => {
                self.enter(top, "from");
                self.pipeline(rest)
            }
            ("$unionWith", "pipeline") => {
                self.enter(top, "coll");
                self.pipeline(rest)
            }
            ("$facet", _) => self.pipeline(rest),
            _ => None,
        }
    }

    /// The documents become those of the collection that `key` of the object `top` names
    /// before the cursor (of none, when it does not).
    fn enter(&mut self, top: &Level, key: &str) {
        let before = &self.toks[top.open + 1..top.entry];
        let name = string_of(self.src, before, key).unwrap_or_default();
        self.docs = Documents::of(CollRef {
            database: self.docs.coll.database.take(),
            name: name.to_string(),
        });
    }

    /// The value of a field of `$group`: an accumulator and its argument.
    fn accumulator(&self, levels: &[Level]) -> Option<Place> {
        let (top, _) = levels.split_first()?;
        if top.at_key() {
            return Some(Place::GroupValue);
        }
        self.expression(levels, false)
    }

    /// An aggregation expression. `operators`: whether an object here is one, and not the
    /// named arguments of an operator, whose keys are words of its own.
    fn expression(&self, levels: &[Level], operators: bool) -> Option<Place> {
        let Some((top, rest)) = levels.split_first() else {
            return self.field_path();
        };
        if top.at_key() {
            return operators.then_some(Place::Expression);
        }
        match top.key {
            // An array: of the arguments of an operator, or (`false`) unknown.
            None => self.expression(rest, operators),
            Some("$literal") => None,
            Some(name) if name.starts_with('$') => {
                let object = rest.first().is_some_and(|l| l.object);
                self.expression(rest, !(object && names_arguments(name)))
            }
            // `$let.vars` names variables, `$sortArray.sortBy` fields of the elements; an
            // array (`$switch.branches`) holds objects with keys of their own.
            Some(name) => {
                let object = rest.first().is_some_and(|l| l.object);
                self.expression(rest, object && !matches!(name, "vars" | "sortBy"))
            }
        }
    }

    /// An expression inside a stage whose own keys are not read: only a field path is sure.
    fn string_expression(&self, levels: &[Level]) -> Option<Place> {
        self.expression(levels, false)
            .filter(|place| *place == Place::FieldPath)
    }

    /// A string in an expression: a field path once it starts with one `$` (`$$` is a
    /// variable, anything else a text).
    fn field_path(&self) -> Option<Place> {
        self.prefix.starts_with('$').then(|| self.path())?
    }

    /// A string that can only be a field path, its `$` typed or not.
    fn path(&self) -> Option<Place> {
        (!self.prefix.starts_with("$$")).then_some(Place::FieldPath)
    }
}

/// Whether the object after the operator `name` has keys of its own (one the lists do not
/// have may).
fn names_arguments(name: &str) -> bool {
    operators::NAMED_ARGUMENTS.contains(&name)
        || !(operators::EXPRESSIONS.contains(&name) || operators::ACCUMULATORS.contains(&name))
}

/// The condition of a field in a filter.
fn condition(levels: &[Level]) -> Option<Place> {
    let (top, rest) = levels.split_first()?;
    match top.key {
        None => top.at_key().then_some(Place::FilterValue),
        Some("$not") => condition(rest),
        Some(_) => None,
    }
}

/// The keys of an object that are fields.
fn fields(levels: &[Level]) -> Option<Place> {
    match levels {
        [object] if object.at_key() => Some(Place::Fields),
        _ => None,
    }
}

/// The levels inside the element of an array with the cursor.
fn element<'l, 's>(levels: &'l [Level<'s>]) -> Option<&'l [Level<'s>]> {
    match levels {
        [list, rest @ ..] if !list.object => Some(rest),
        _ => None,
    }
}

/// `place`, when the value is the cursor's string.
fn string(levels: &[Level], place: Place) -> Option<Place> {
    levels.is_empty().then_some(place)
}
