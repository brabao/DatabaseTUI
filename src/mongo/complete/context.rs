//! The context at the cursor: what fits there, and what it needs to be offered.

use crate::lang::token::{Token, TokenKind};
use crate::mongo::lexer::is_ident_part;
use crate::mongo::{methods, split_statements, tokenize};

use super::arguments::{self, Argument};

/// What fits at the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Want {
    /// Nothing (inside a string or comment, after an unknown value, a declaration...).
    None,
    /// A global name: `db` and the shell's functions; `use` and `show` too at
    /// `statement_start`.
    Global {
        /// Whether the name starts the statement.
        statement_start: bool,
    },
    /// After `db.` (`database: None`, the tab's) or `db.getSiblingDB("x").` (`Some("x")`):
    /// collections and database methods.
    Database {
        /// The database `getSiblingDB` names, if any.
        database: Option<String>,
    },
    /// After a collection: collection methods.
    Collection,
    /// After a call that returns a cursor: its methods.
    Cursor {
        /// Whether the cursor is the one of `aggregate`.
        aggregate: bool,
    },
    /// After `use `: databases.
    UseDatabase,
    /// After `show `: what `show` takes.
    Show,
    /// Inside the arguments of a call of the shell.
    Argument {
        /// The collection the documents there come from.
        coll: CollRef,
        /// What the position takes.
        place: Place,
    },
}

/// A collection a statement names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollRef {
    /// The database `getSiblingDB` names (`None`: the tab's).
    pub database: Option<String>,
    /// The collection's name; empty when the position has no collection
    /// (`db.aggregate([…])`, `getCollection("`).
    pub name: String,
}

/// What a position inside the arguments of a call takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// A key of a filter: fields, `$and`, `$or`...
    Filter,
    /// A key of the condition of a field (`{field: {`): `$gt`, `$in`...
    FilterValue,
    /// A key that is a field (projections, sorts, documents, `$set`...), or a string of
    /// `$unset`.
    Fields,
    /// A key of an update: `$set`, `$inc`...
    UpdateTop,
    /// A key of the value this update operator (`$push`) gives a field: its modifiers (see
    /// [`modifiers`](crate::mongo::operators::modifiers)).
    Modifiers(String),
    /// The key of a stage of a pipeline: `$match`, `$group`...
    Stage,
    /// A key of the object of this stage: the words it takes (see
    /// [`stage_keys`](crate::mongo::operators::stage_keys)).
    StageKeys(String),
    /// A key of the value of a field of `$group`: the accumulators.
    GroupValue,
    /// A key of an aggregation expression: its operators.
    Expression,
    /// A string that is a field path of an expression (`"$field"`).
    FieldPath,
    /// A string that is a field's name (`distinct("`, `localField`).
    FieldName,
    /// A string that is a collection's name (`from`, `$out`, `getCollection("`).
    CollectionName,
}

impl Place {
    /// Whether fields are offered here.
    pub fn takes_fields(&self) -> bool {
        matches!(
            self,
            Place::Filter | Place::Fields | Place::FieldPath | Place::FieldName
        )
    }
}

/// The cursor's context in a script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Context {
    /// What fits at the cursor.
    pub want: Want,
    /// The name typed before the cursor (what a string holds before it, when `quoted`); as a
    /// key that is a field, the whole path (`endereco.ci`).
    pub prefix: String,
    /// Byte of the source where that name starts (what accepting replaces from): after the
    /// opening quote, when `quoted`.
    pub start: usize,
    /// Byte where the name around the cursor ends (what `Tab` replaces to): before the
    /// closing quote, when `quoted` and `closed`.
    pub word_end: usize,
    /// Whether the cursor is inside a string.
    pub quoted: bool,
    /// The quote a name that needs one is written with: the one the string opened, else `"`.
    pub quote: char,
    /// Whether the string the cursor is in has its closing quote after the cursor. Accepting
    /// a name in one that has not writes it.
    pub closed: bool,
    /// The fields the statement itself gives the documents before the cursor (those a
    /// `$group` or an `$addFields` names...), each once.
    pub extra_fields: Vec<String>,
    /// Whether the documents at the cursor still have the fields of their collection: `false`
    /// after a stage that replaces them, and outside the arguments of a call.
    pub source_fields: bool,
    /// Whether the position is a document inserted as it is, whose keys are names and never
    /// paths: `{"a.b": 1}` would insert a field called `a.b`.
    pub names_only: bool,
}

impl Context {
    /// Whether some name fits (`want` is not `None`).
    pub fn fits(&self) -> bool {
        self.want != Want::None
    }

    /// The database the context needs the collections of when it names one
    /// (`getSiblingDB("x").`): to list them, or to know that one of them exists.
    pub fn named_database(&self) -> Option<&str> {
        match &self.want {
            Want::Database { database } => database.as_deref(),
            Want::Argument { coll, .. } => coll.database.as_deref(),
            _ => None,
        }
    }

    /// Whether fields are offered: the position takes them, and what is typed there does not
    /// start an operator (a `$`, except in a field path).
    pub fn takes_fields(&self) -> bool {
        match &self.want {
            Want::Argument { place, .. } => {
                place.takes_fields()
                    && (*place == Place::FieldPath || !self.prefix.starts_with('$'))
            }
            _ => false,
        }
    }

    /// The collection whose fields the position asks for: `None` when it takes no fields
    /// ([`Context::takes_fields`]), has no collection, or comes after a stage that replaced
    /// the documents.
    pub fn collection(&self) -> Option<&CollRef> {
        match &self.want {
            Want::Argument { coll, .. }
                if self.takes_fields() && self.source_fields && !coll.name.is_empty() =>
            {
                Some(coll)
            }
            _ => None,
        }
    }
}

/// The most calls and members walked back from the cursor, and the most brackets open
/// between a call and the cursor (deeper ones get nothing).
pub const MAX_CHAIN: usize = 32;

/// The keywords an expression or a statement follows (`new Obj`, `await db`,
/// `else db`...): a global name fits after them, `use` and `show` excepted.
const EXPRESSION_KEYWORDS: &[&str] = &[
    "await", "case", "delete", "do", "else", "in", "new", "of", "return", "throw", "typeof",
    "void", "yield",
];

/// Names the shell's objects answer in their own way, whatever their kind: `then`
/// (`undefined`, for `await`), `toString`, `toJSON` and `valueOf`.
pub(super) const OWN_KEYS: &[&str] = &["then", "toString", "toJSON", "valueOf"];

/// The context at byte `cursor` of `src` (any text around the statement, as the editor's
/// window gives it).
///
/// The statement is the last one [`split_statements`] finds in the text up to the cursor
/// with a name character (`_`) in the cursor's place, so an empty prefix still forms a
/// token and the splitting rules decide whether the cursor started a new statement. When
/// that character falls inside a comment, regular expression or template text, nothing
/// fits. Else the significant tokens before the prefix are read backwards:
///
/// - inside the arguments of a call the shell knows, a [`Place`] says what fits a key or a
///   string: it is read from the path of keys and indexes between the call's `(` and the
///   cursor, at most [`MAX_CHAIN`] brackets. Where that path is not certain (a function, a
///   spread, a bracket of the wrong kind, a method that takes something else...) the rules
///   below hold;
/// - inside any other string, nothing;
/// - `<value>.` (or `?.`) fits what that value has: `db` (not after a `.`) and
///   `db.getSiblingDB("x")` are databases; `<database>.<name>`, `<collection>.<name>`
///   (when `name` is not a method of the receiver), `<receiver>["name"]` and
///   `db.getCollection("x")` are collections; `find(…)`, `aggregate(…)` and the cursor
///   methods that return the cursor are cursors. The arguments of `getSiblingDB` and
///   `getCollection` count only as a string literal without a backslash; at most
///   [`MAX_CHAIN`] calls and members are walked;
/// - `use` or `show` as the only token: databases, or what `show` takes;
/// - nothing, `(`, `,`, `[`, `{`, `${`, `:`, an operator or a keyword an expression or a
///   statement follows (`return`, `new`, `await`, `typeof`, `void`, `delete`, `throw`,
///   `case`, `in`, `of`, `yield`, `else`, `do`): a global name.
///
/// Anything else fits nothing. With [`Want::None`] the prefix is empty and
/// `start == word_end == cursor`.
///
/// A `cursor` past the end of `src` reads as at its end, and one inside a char as at that
/// char's start.
pub fn analyze(src: &str, cursor: usize) -> Context {
    let mut cursor = cursor.min(src.len());
    while !src.is_char_boundary(cursor) {
        cursor -= 1;
    }
    let nothing = Context {
        want: Want::None,
        prefix: String::new(),
        start: cursor,
        word_end: cursor,
        quoted: false,
        quote: '"',
        closed: false,
        extra_fields: Vec::new(),
        source_fields: false,
        names_only: false,
    };
    let probe = format!("{}_", &src[..cursor]);
    let tokens = tokenize(&probe);
    // The `_` ends the probe, so the last token holds it.
    let Some(word) = tokens.last() else {
        return nothing;
    };
    let quote = match word.kind {
        TokenKind::Identifier => None,
        TokenKind::String => match probe[word.start..].chars().next() {
            Some(q @ ('\'' | '"')) => Some(q),
            _ => return nothing,
        },
        _ => return nothing,
    };
    let start = word.start + quote.map_or(0, char::len_utf8);
    let prefix = &probe[start..cursor];
    if quote.is_some() && prefix.contains('\\') {
        // An escape (or a string that goes on from the line above): not a name.
        return nothing;
    }
    let statement = split_statements(&probe)
        .last()
        .map_or(word.start, |r| r.start);
    let first = tokens.partition_point(|t| t.start < statement);
    let before: Vec<Token> = tokens[first..tokens.len() - 1]
        .iter()
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment))
        .copied()
        .collect();
    let mut context = Context {
        prefix: prefix.to_string(),
        start,
        ..nothing.clone()
    };
    let mut found = arguments::at(&probe, &before, quote.is_some(), prefix);
    if quote.is_none() {
        // A path of names is not a key, and it is one once quoted.
        let (before, path) = bare_path(&probe, &before, start);
        if path < start {
            let typed = &probe[path..cursor];
            found = arguments::at(&probe, before, false, typed)
                .filter(|found| found.place.takes_fields() && !found.names_only);
            if found.is_some() {
                context.prefix = typed.to_string();
                context.start = path;
            }
        }
    }
    let mut key = false;
    if let Some(found) = found {
        let Argument {
            coll,
            place,
            extra_fields,
            source_fields,
            names_only,
            at_key,
        } = found;
        key = at_key;
        context.want = Want::Argument { coll, place };
        context.extra_fields = extra_fields;
        context.source_fields = source_fields;
        context.names_only = names_only;
    } else if quote.is_none() {
        context.want = want_after(&probe, &before);
    }
    if context.want == Want::None {
        return nothing;
    }
    match quote {
        Some(quote) => {
            context.quoted = true;
            context.quote = quote;
            (context.closed, context.word_end) = rest_of_string(src, word.start, cursor, key);
        }
        None => {
            let field =
                matches!(&context.want, Want::Argument { place, .. } if place.takes_fields());
            context.word_end = if field {
                path_end(src, cursor)
            } else {
                name_end(src, cursor, is_ident_part)
            };
        }
    }
    context
}

/// Where the run of chars `part` accepts ends, from byte `cursor` of `src`.
fn name_end(src: &str, cursor: usize, part: impl Fn(char) -> bool) -> usize {
    let rest = &src[cursor..];
    cursor + rest.find(|c| !part(c)).unwrap_or(rest.len())
}

/// Where the path of names (`a.b`) around the cursor ends, from byte `cursor` of `src`. A `.`
/// is part of it only between two chars of names: the ones of a spread (`{cli|...base}`) are
/// not.
fn path_end(src: &str, cursor: usize) -> usize {
    let mut end = name_end(src, cursor, is_ident_part);
    while src[..end].ends_with(is_ident_part) {
        let Some(next) = src[end..].strip_prefix('.') else {
            break;
        };
        if !next.starts_with(is_ident_part) {
            break;
        }
        end = name_end(src, end + 1, is_ident_part);
    }
    end
}

/// The path of names that ends right before byte `start`, where the word at the cursor starts:
/// the tokens before it and the byte where it starts (`toks` and `start` when there is none).
fn bare_path<'t>(src: &str, mut toks: &'t [Token], mut start: usize) -> (&'t [Token], usize) {
    while let [rest @ .., name, dot] = toks {
        let is_name = matches!(name.kind, TokenKind::Identifier | TokenKind::Keyword);
        if !is_name || name.end != dot.start || dot.end != start || &src[dot.start..start] != "." {
            break;
        }
        (toks, start) = (rest, name.start);
    }
    (toks, start)
}

/// Whether the string that opens at byte `open` of `src` and holds the cursor is closed after
/// it, and where the name around the cursor ends. `key`: the string is the key of an object.
///
/// The next quote may be the opening one of another string (`{"na|: "/b"}`), so the line is
/// read both ways: with that quote closing this string, and with this string ending where the
/// name does. The way where what comes next can follow a string wins. When that does not tell
/// them apart, the quote closes only if that leaves no string open and the other way does; in
/// doubt it does not, and nothing past the name is taken.
fn rest_of_string(src: &str, open: usize, cursor: usize, key: bool) -> (bool, usize) {
    let name = path_end(src, cursor);
    let end = name_end(src, cursor, |c| !matches!(c, '\n' | '\r'));
    let Some(closed) = Reading::of(&src[open..end], key) else {
        return (false, name);
    };
    // An empty string stands for this one.
    let closes = match Reading::of(&format!("\"\"{}", &src[name..end]), key) {
        Some(cut) => match (closed.next, cut.next) {
            (Next::Wrong, Next::Wrong) | (Next::Fits, Next::Fits | Next::Nothing) => {
                closed.balanced && !cut.balanced
            }
            (_, Next::Wrong) => true,
            (Next::Wrong | Next::Nothing, _) => false,
        },
        None => true,
    };
    if closes {
        (true, open + closed.end - 1)
    } else {
        (false, name)
    }
}

/// What comes after a string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    /// Something that can follow it.
    Fits,
    /// The end of the line.
    Nothing,
    /// Something that cannot.
    Wrong,
}

/// A line that starts with a string, read as code.
struct Reading {
    /// Where the string ends, its closing quote included.
    end: usize,
    /// What follows it.
    next: Next,
    /// Whether the line leaves no string open.
    balanced: bool,
}

impl Reading {
    /// Reads `line`; `None` when its string is not closed. After a `key` go a `:`, a `,`, a
    /// `}` or a spread (the `,` before it still to be typed); after a value, whatever ends or
    /// continues an expression.
    fn of(line: &str, key: bool) -> Option<Reading> {
        // The space ends up inside the string that the line leaves open.
        let probe = format!("{line} ");
        let tokens = tokenize(&probe);
        let (string, rest) = tokens.split_first()?;
        if string.end == probe.len() {
            return None;
        }
        let next = rest
            .iter()
            .find(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment));
        let next = next.map_or(Next::Nothing, |t| {
            let fits = match (t.kind, &probe[t.start..t.end]) {
                (TokenKind::Punct, "," | "}") => true,
                (TokenKind::Operator, "...") => true,
                (TokenKind::Punct, ":") => key,
                (TokenKind::Punct, ")" | "]" | ".") => !key,
                (TokenKind::Operator | TokenKind::Semicolon, _) => !key,
                _ => false,
            };
            if fits {
                Next::Fits
            } else {
                Next::Wrong
            }
        });
        Some(Reading {
            end: string.end,
            next,
            balanced: rest.last().is_none_or(|t| t.kind != TokenKind::String),
        })
    }
}

/// What fits after the significant tokens `toks` of the statement.
fn want_after(src: &str, toks: &[Token]) -> Want {
    let text = |t: &Token| &src[t.start..t.end];
    match toks {
        [] => Want::Global {
            statement_start: true,
        },
        [only] if only.kind == TokenKind::Identifier && text(only) == "use" => Want::UseDatabase,
        [only] if only.kind == TokenKind::Identifier && text(only) == "show" => Want::Show,
        [receiver @ .., dot] if is_dot(src, dot) => value(src, receiver, 0).want(),
        [.., last] => {
            let global = match last.kind {
                TokenKind::Operator | TokenKind::Semicolon => true,
                TokenKind::Punct => matches!(text(last), "(" | "," | "[" | "{" | "${" | ":"),
                TokenKind::Keyword => EXPRESSION_KEYWORDS.contains(&text(last)),
                _ => false,
            };
            if global {
                Want::Global {
                    statement_start: false,
                }
            } else {
                Want::None
            }
        }
    }
}

/// Whether `t` is a member access: `.` or `?.`.
pub(super) fn is_dot(src: &str, t: &Token) -> bool {
    matches!(
        (t.kind, &src[t.start..t.end]),
        (TokenKind::Punct, ".") | (TokenKind::Operator, "?.")
    )
}

/// A value of the shell, as far as the text says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Value {
    /// Anything the shell's objects are not.
    Unknown,
    /// `db`, or the one `getSiblingDB` names.
    Database { database: Option<String> },
    /// A collection.
    Collection(CollRef),
    /// The cursor of `find` or `aggregate`, with its collection (`None`: `db.aggregate`).
    Cursor {
        aggregate: bool,
        coll: Option<CollRef>,
    },
}

impl Value {
    /// What the value offers after a `.`.
    fn want(self) -> Want {
        match self {
            Value::Unknown => Want::None,
            Value::Database { database } => Want::Database { database },
            Value::Collection(_) => Want::Collection,
            Value::Cursor { aggregate, .. } => Want::Cursor { aggregate },
        }
    }
}

/// The value the tokens `toks` end with. `depth` counts the calls and members walked so far.
pub(super) fn value(src: &str, toks: &[Token], depth: usize) -> Value {
    if depth >= MAX_CHAIN {
        return Value::Unknown;
    }
    let Some((last, rest)) = toks.split_last() else {
        return Value::Unknown;
    };
    let text = &src[last.start..last.end];
    match (last.kind, text) {
        (TokenKind::Identifier, "db") if !rest.last().is_some_and(|t| is_dot(src, t)) => {
            Value::Database { database: None }
        }
        (TokenKind::Identifier, name) => match rest.split_last() {
            Some((dot, receiver)) if is_dot(src, dot) => {
                member(value(src, receiver, depth + 1), name)
            }
            _ => Value::Unknown,
        },
        (TokenKind::Punct, "]") => {
            let Some(open) = opening(src, rest) else {
                return Value::Unknown;
            };
            match (&rest[..open], &rest[open + 1..]) {
                (receiver, [key]) => match literal(src, key) {
                    Some(name) => member(value(src, receiver, depth + 1), name),
                    None => Value::Unknown,
                },
                _ => Value::Unknown,
            }
        }
        (TokenKind::Punct, ")") => {
            let Some(open) = opening(src, rest) else {
                return Value::Unknown;
            };
            let args = &rest[open + 1..];
            match method(src, &rest[..open]) {
                Some((receiver, name)) => call(src, value(src, receiver, depth + 1), name, args),
                None => Value::Unknown,
            }
        }
        _ => Value::Unknown,
    }
}

/// The receiver and the name of the method the tokens `toks` end with
/// (`<receiver>.<name>`).
pub(super) fn method<'s, 't>(src: &'s str, toks: &'t [Token]) -> Option<(&'t [Token], &'s str)> {
    match toks {
        [receiver @ .., dot, name] if is_dot(src, dot) && name.kind == TokenKind::Identifier => {
            Some((receiver, &src[name.start..name.end]))
        }
        _ => None,
    }
}

/// Member `name` of `receiver`: a collection, unless it is a method of the receiver or a name
/// the shell's objects answer in their own way.
fn member(receiver: Value, name: &str) -> Value {
    if OWN_KEYS.contains(&name) {
        return Value::Unknown;
    }
    match receiver {
        Value::Database { database } if !methods::DATABASE.contains(&name) => {
            Value::Collection(CollRef {
                database,
                name: name.to_string(),
            })
        }
        Value::Collection(coll) if !methods::COLLECTION.contains(&name) => {
            Value::Collection(CollRef {
                name: format!("{}.{name}", coll.name),
                ..coll
            })
        }
        _ => Value::Unknown,
    }
}

/// What calling method `name` of `receiver` with the argument tokens `args` returns.
fn call(src: &str, receiver: Value, name: &str, args: &[Token]) -> Value {
    let named = match args {
        [arg] => literal(src, arg),
        _ => None,
    };
    match (receiver, name, named) {
        (Value::Database { .. }, "getSiblingDB", Some(database)) => Value::Database {
            database: Some(database.to_string()),
        },
        (Value::Database { database }, "getCollection", Some(name)) => Value::Collection(CollRef {
            database,
            name: name.to_string(),
        }),
        (Value::Database { .. }, "aggregate", _) => Value::Cursor {
            aggregate: true,
            coll: None,
        },
        (Value::Collection(coll), "aggregate" | "find", _) => Value::Cursor {
            aggregate: name == "aggregate",
            coll: Some(coll),
        },
        (Value::Cursor { aggregate, coll }, name, _)
            if methods::CURSOR_CHAIN.contains(&name)
                && cursor_methods(aggregate).contains(&name) =>
        {
            Value::Cursor { aggregate, coll }
        }
        _ => Value::Unknown,
    }
}

/// The methods of the cursor of `aggregate` or of `find`.
pub(super) fn cursor_methods(aggregate: bool) -> &'static [&'static str] {
    if aggregate {
        methods::AGGREGATE_CURSOR
    } else {
        methods::FIND_CURSOR
    }
}

/// The index in `toks` of the bracket that the one right after them closes.
fn opening(src: &str, toks: &[Token]) -> Option<usize> {
    let mut depth = 1usize;
    for (i, t) in toks.iter().enumerate().rev() {
        if t.kind != TokenKind::Punct {
            continue;
        }
        match &src[t.start..t.end] {
            ")" | "]" | "}" => depth += 1,
            "(" | "[" | "{" | "${" => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// The text of `t` when it is a closed `'` or `"` string literal without a backslash.
pub(super) fn literal<'s>(src: &'s str, t: &Token) -> Option<&'s str> {
    let text = &src[t.start..t.end];
    let quote = text.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    let inner = text.get(1..text.len().checked_sub(1)?)?;
    (t.kind == TokenKind::String && text.ends_with(quote) && !inner.contains('\\')).then_some(inner)
}
