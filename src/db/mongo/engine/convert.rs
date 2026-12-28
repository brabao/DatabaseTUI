//! JavaScript values to BSON and back.
//!
//! Every conversion is bounded (Global Constraints): nesting deeper than [`MAX_DEPTH`]
//! (which is also how a cyclic value ends) and, from JavaScript, a value larger than
//! [`MAX_BSON`] stop it with an error instead of overflowing the engine thread's stack or
//! eating its memory, and every 1024 visited values it looks at the [`Interrupter`], so a
//! cancel stops a large conversion too. Reading an object can run JavaScript (getters,
//! proxy traps); the caller holds no engine state borrowed while converting.
//!
//! **BSON types** (plan decision 24). Int32 and Double are numbers; a number that is an
//! integer fitting in 32 bits goes back as Int32, any other as Double, and a `BigInt` as
//! Int64 (out of range: [`ConvertError::OutOfRange`]). Dates are `Date` (outside the range
//! of a JavaScript date, a branded `"other"`), regular expressions `RegExp` with the flags
//! `i m s u` (BSON keeps those, sorted; `g`, `y`, `d` and `v` mean nothing there and are
//! dropped; a BSON regex with other options, or a pattern `RegExp` refuses, stays a branded
//! `"regex"`). Every other type is an object of one of the prelude's prototypes, branded by
//! an own, non-enumerable [`BRAND`] property and holding its content in own, non-enumerable,
//! read-only properties:
//!
//! | Brand | BSON | Content |
//! |---|---|---|
//! | `"int"` | Int32 (`new NumberInt(n)`; Int32 from BSON is a number) | `value`: a number |
//! | `"oid"` | ObjectId | `value`: 24 hex digits |
//! | `"long"` | Int64 | `value`: decimal digits |
//! | `"decimal"` | Decimal128 | `value`: the decimal string |
//! | `"binary"` | binData (UUID: subtype 4) | `subtype`: 0-255, `base64` |
//! | `"timestamp"` | Timestamp | `t`, `i`: 0 to 2³²-1 |
//! | `"minKey"`, `"maxKey"` | MinKey, MaxKey | none |
//! | `"regex"` | regex | `pattern`, `options` |
//! | `"other"` | symbol, JavaScript code, DBPointer, a far date | `value`: canonical Extended JSON |
//!
//! Any own `__bson` property, enumerable or not, is read as a brand: the field name is
//! reserved, and a document with a `__bson` field converts as the value its brand names
//! (or fails with a `TypeError` when the content is not valid for it). The brand and its
//! content are checked on every conversion, so a forged one is an error, never a panic.

use base64::engine::general_purpose::STANDARD as BASE64;
use base64::Engine as _;
use bson::oid::ObjectId;
use bson::spec::BinarySubtype;
use bson::{Binary, Bson, DateTime, Decimal128, Document, Regex, Timestamp};
use rquickjs::function::IntoArgs;
use rquickjs::object::{Filter, Property};
use rquickjs::{qjs, Array, Atom, Coerced, Ctx, Function, Object, Type, Value};

use super::Interrupter;
use crate::db::mongo::convert::{MAX_BSON, MAX_DEPTH};
use crate::db::DbError;
use crate::i18n::{trf, Msg};

/// How often, in visited values, a conversion looks at the interrupter.
const CHECK_EVERY: usize = 1024;

/// The own property that marks an object as a BSON value (reserved as a field name).
pub const BRAND: &str = "__bson";

/// The most characters of an offending value an error message quotes.
const QUOTE_MAX: usize = 64;

/// The milliseconds a JavaScript `Date` can hold, on each side of the epoch.
const JS_DATE_MAX: u64 = 8_640_000_000_000_000;

/// Why a conversion stopped.
#[derive(Debug)]
pub enum ConvertError {
    /// The value is nested deeper than [`MAX_DEPTH`], or refers to itself.
    TooDeep,
    /// The value is larger than [`MAX_BSON`].
    TooLarge,
    /// The value has no BSON form; holds its type name.
    Unsupported(&'static str),
    /// Not a valid value of a BSON type: a constructor's argument or a brand's content.
    /// Holds the type's shell name and the offending value, quoted.
    Invalid(&'static str, String),
    /// A number that does not fit the BSON type; holds the type's shell name and the number.
    OutOfRange(&'static str, String),
    /// The statement's generation was interrupted.
    Cancelled,
    /// JavaScript threw while the value was read (a getter or a proxy trap); the exception
    /// is pending in the context.
    Js(rquickjs::Error),
}

impl ConvertError {
    /// The localized message of a value error, `None` for [`ConvertError::Cancelled`] and
    /// [`ConvertError::Js`].
    pub fn message(&self) -> Option<String> {
        Some(match self {
            ConvertError::TooDeep => trf(Msg::MongoTooDeep, &[("n", &MAX_DEPTH)]),
            ConvertError::TooLarge => trf(Msg::MongoTooLarge, &[("mb", &(MAX_BSON >> 20))]),
            ConvertError::Unsupported(t) => trf(Msg::MongoUnsupportedValue, &[("type", t)]),
            ConvertError::Invalid(t, v) => {
                trf(Msg::MongoInvalidBsonValue, &[("type", t), ("value", v)])
            }
            ConvertError::OutOfRange(t, v) => {
                trf(Msg::MongoBsonOutOfRange, &[("type", t), ("value", v)])
            }
            ConvertError::Cancelled | ConvertError::Js(_) => return None,
        })
    }

    /// The statement error of a value error or a cancel; `None` for [`ConvertError::Js`],
    /// whose exception the caller reads from the context.
    pub fn into_db_error(self) -> Result<DbError, rquickjs::Error> {
        match self {
            ConvertError::Cancelled => Ok(DbError::Cancelled),
            ConvertError::Js(e) => Err(e),
            other => Ok(DbError::Query {
                message: other.message().unwrap_or_default(),
                position: None,
            }),
        }
    }

    /// The same error with a range error made a plain invalid value: a brand's content is
    /// either valid or not.
    fn forged(self) -> Self {
        match self {
            ConvertError::OutOfRange(t, v) => ConvertError::Invalid(t, v),
            other => other,
        }
    }
}

impl From<rquickjs::Error> for ConvertError {
    fn from(e: rquickjs::Error) -> Self {
        ConvertError::Js(e)
    }
}

/// The running budget of one conversion: the interrupter of the statement's generation and
/// the bytes converted so far.
pub struct Limits<'a> {
    interrupter: &'a Interrupter,
    generation: u64,
    visited: usize,
    bytes: usize,
}

impl<'a> Limits<'a> {
    /// A fresh budget for a conversion done by generation `generation`.
    pub fn new(interrupter: &'a Interrupter, generation: u64) -> Self {
        Self {
            interrupter,
            generation,
            visited: 0,
            bytes: 0,
        }
    }

    /// Counts one visited value; every [`CHECK_EVERY`] values, stops if interrupted.
    fn visit(&mut self) -> Result<(), ConvertError> {
        self.visited += 1;
        if self.visited.is_multiple_of(CHECK_EVERY)
            && self.interrupter.is_interrupted(self.generation)
        {
            return Err(ConvertError::Cancelled);
        }
        Ok(())
    }

    /// Adds `n` bytes of BSON; stops past [`MAX_BSON`].
    fn grow(&mut self, n: usize) -> Result<(), ConvertError> {
        self.bytes = self.bytes.saturating_add(n);
        if self.bytes > MAX_BSON {
            return Err(ConvertError::TooLarge);
        }
        Ok(())
    }
}

/// The kinds of branded objects (see the module documentation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Brand {
    Int,
    Oid,
    Long,
    Decimal,
    Binary,
    Timestamp,
    MinKey,
    MaxKey,
    Regex,
    Other,
}

impl Brand {
    const ALL: [Brand; 10] = [
        Brand::Int,
        Brand::Oid,
        Brand::Long,
        Brand::Decimal,
        Brand::Binary,
        Brand::Timestamp,
        Brand::MinKey,
        Brand::MaxKey,
        Brand::Regex,
        Brand::Other,
    ];

    /// The value of the [`BRAND`] property, and the prototype's key in the prelude's record.
    fn tag(self) -> &'static str {
        match self {
            Brand::Int => "int",
            Brand::Oid => "oid",
            Brand::Long => "long",
            Brand::Decimal => "decimal",
            Brand::Binary => "binary",
            Brand::Timestamp => "timestamp",
            Brand::MinKey => "minKey",
            Brand::MaxKey => "maxKey",
            Brand::Regex => "regex",
            Brand::Other => "other",
        }
    }

    fn from_tag(tag: &str) -> Option<Brand> {
        Brand::ALL.into_iter().find(|b| b.tag() == tag)
    }

    /// The name error messages give the type: its shell constructor's, where it has one.
    fn label(self) -> &'static str {
        match self {
            Brand::Int => "NumberInt",
            Brand::Oid => "ObjectId",
            Brand::Long => "NumberLong",
            Brand::Decimal => "NumberDecimal",
            Brand::Binary => "BinData",
            Brand::Timestamp => "Timestamp",
            Brand::MinKey => "MinKey",
            Brand::MaxKey => "MaxKey",
            Brand::Regex => "regex",
            Brand::Other => BRAND,
        }
    }
}

/// The prelude's record of the BSON types (`__dbtui.types`): the prototypes of the branded
/// objects and the helpers that reach dates and regular expressions through the builtins
/// saved before any user code ran. Looked up once per conversion, when first needed.
struct Prelude<'js> {
    ctx: Ctx<'js>,
    types: Option<Object<'js>>,
    protos: Option<Object<'js>>,
    /// Whether a nested `undefined` is `Bson::Undefined` instead of `null` in an array and
    /// nothing in a document.
    keep_undefined: bool,
}

impl<'js> Prelude<'js> {
    fn new(ctx: Ctx<'js>) -> Self {
        Self {
            ctx,
            types: None,
            protos: None,
            keep_undefined: false,
        }
    }

    fn types(&mut self) -> Result<Object<'js>, ConvertError> {
        if let Some(t) = &self.types {
            return Ok(t.clone());
        }
        let host: Object = self.ctx.globals().get("__dbtui")?;
        let types: Object = host.get("types")?;
        self.types = Some(types.clone());
        Ok(types)
    }

    /// Calls the record's helper `name`.
    fn call<A: IntoArgs<'js>, R: rquickjs::FromJs<'js>>(
        &mut self,
        name: &str,
        args: A,
    ) -> Result<R, ConvertError> {
        let f: Function = self.types()?.get(name)?;
        Ok(f.call(args)?)
    }

    /// The prototype of `brand`'s objects.
    fn proto(&mut self, brand: Brand) -> Result<Object<'js>, ConvertError> {
        let protos = match &self.protos {
            Some(p) => p.clone(),
            None => {
                let p: Object = self.types()?.get("protos")?;
                self.protos = Some(p.clone());
                p
            }
        };
        Ok(protos.get(brand.tag())?)
    }
}

/// Converts a JavaScript value to BSON; `None` for `undefined`.
///
/// Numbers that are integers fitting in 32 bits become `Int32` (`-0` and the rest
/// `Double`), a `BigInt` becomes `Int64`, dates, regular expressions and branded objects
/// the BSON type they hold (module documentation); arrays are read by index (`length`,
/// not the iterator), with `undefined` and holes as `null`; other objects by their own
/// enumerable string keys in JavaScript order, leaving out keys whose value is `undefined`.
/// Functions and symbols are [`ConvertError::Unsupported`].
pub fn to_bson(v: &Value<'_>, limits: &mut Limits<'_>) -> Result<Option<Bson>, ConvertError> {
    let mut js = Prelude::new(v.ctx().clone());
    value_to_bson(v, 0, limits, &mut js)
}

/// Converts an argument of a shell call: as [`to_bson`], but an `undefined` inside it is
/// `Bson::Undefined`, for the caller to find ([`undefined_in`]) and replace
/// ([`undefined_to_null`]): a key that vanished would widen a filter.
pub(super) fn argument_to_bson(
    v: &Value<'_>,
    limits: &mut Limits<'_>,
) -> Result<Option<Bson>, ConvertError> {
    let mut js = Prelude::new(v.ctx().clone());
    js.keep_undefined = true;
    value_to_bson(v, 0, limits, &mut js)
}

/// The path (`a.b`, `$and.0._id`) of the first `undefined` in `d`.
pub(super) fn undefined_in(d: &Document) -> Option<String> {
    d.iter().find_map(|(key, b)| undefined_within(key, b))
}

/// The path of the first `undefined` in `b`, the value of `key`, which starts it.
pub(super) fn undefined_within(key: &str, b: &Bson) -> Option<String> {
    let rest = match b {
        Bson::Undefined => return Some(key.to_string()),
        Bson::Document(d) => undefined_in(d),
        Bson::Array(items) => items
            .iter()
            .enumerate()
            .find_map(|(i, item)| undefined_within(&i.to_string(), item)),
        _ => None,
    };
    rest.map(|rest| format!("{key}.{rest}"))
}

/// Replaces every `undefined` in `b` with `null`, as mongosh sends it.
pub(super) fn undefined_to_null(b: &mut Bson) {
    match b {
        Bson::Undefined => *b = Bson::Null,
        Bson::Document(d) => d.iter_mut().for_each(|(_, b)| undefined_to_null(b)),
        Bson::Array(items) => items.iter_mut().for_each(undefined_to_null),
        _ => {}
    }
}

fn value_to_bson<'js>(
    v: &Value<'js>,
    depth: usize,
    limits: &mut Limits<'_>,
    js: &mut Prelude<'js>,
) -> Result<Option<Bson>, ConvertError> {
    limits.visit()?;
    let b = match v.type_of() {
        Type::Undefined | Type::Uninitialized => return Ok(None),
        Type::Null => Bson::Null,
        Type::Bool => {
            limits.grow(1)?;
            Bson::Boolean(v.as_bool().unwrap_or_default())
        }
        Type::Int => {
            limits.grow(4)?;
            Bson::Int32(v.as_int().unwrap_or_default())
        }
        Type::Float => number(v.as_float().unwrap_or_default(), limits)?,
        Type::String => {
            let s = v
                .as_string()
                .map(|s| s.to_string())
                .transpose()?
                .unwrap_or_default();
            limits.grow(s.len() + 5)?;
            Bson::String(s)
        }
        Type::Array => {
            let Some(arr) = v.as_array() else {
                return Err(ConvertError::Unsupported("array"));
            };
            Bson::Array(array_to_bson(arr, depth, limits, js)?)
        }
        Type::Object | Type::Proxy | Type::Exception => {
            let Some(obj) = v.as_object() else {
                return Err(ConvertError::Unsupported("object"));
            };
            match typed_to_bson(obj, depth, limits, js)? {
                Some(b) => b,
                None => Bson::Document(object_to_document(obj, depth, limits, js)?),
            }
        }
        Type::BigInt => {
            limits.grow(8)?;
            Bson::Int64(bigint(v)?)
        }
        Type::Function | Type::Constructor => return Err(ConvertError::Unsupported("function")),
        Type::Symbol => return Err(ConvertError::Unsupported("symbol")),
        Type::Promise => return Err(ConvertError::Unsupported("Promise")),
        other => return Err(ConvertError::Unsupported(other.as_str())),
    };
    Ok(Some(b))
}

fn number(f: f64, limits: &mut Limits<'_>) -> Result<Bson, ConvertError> {
    let int32 = f.fract() == 0.0
        && f >= f64::from(i32::MIN)
        && f <= f64::from(i32::MAX)
        && !(f == 0.0 && f.is_sign_negative());
    if int32 {
        limits.grow(4)?;
        // In range and integral: the cast is exact.
        Ok(Bson::Int32(f as i32))
    } else {
        limits.grow(8)?;
        Ok(Bson::Double(f))
    }
}

/// A `BigInt` as an `i64`; [`ConvertError::OutOfRange`] when it does not fit.
fn bigint(v: &Value<'_>) -> Result<i64, ConvertError> {
    // `ToString` of a BigInt primitive runs no user code.
    let digits = v.get::<Coerced<String>>()?.0;
    digits
        .parse()
        .map_err(|_| ConvertError::OutOfRange(Brand::Long.label(), shorten(&digits)))
}

/// The BSON value of a date, a regular expression or a branded object; `None` for any
/// other object.
fn typed_to_bson<'js>(
    obj: &Object<'js>,
    depth: usize,
    limits: &mut Limits<'_>,
    js: &mut Prelude<'js>,
) -> Result<Option<Bson>, ConvertError> {
    if has_own(obj, BRAND, limits)? {
        return branded_to_bson(obj, depth, limits).map(Some);
    }
    let raw = obj.as_raw();
    // SAFETY: `JS_IsDate` only reads the tag and class id of the value, which `obj` keeps
    // alive; it takes no context and runs no JavaScript.
    if unsafe { qjs::JS_IsDate(raw) } {
        let ms: f64 = js.call("dateMs", (obj.clone(),))?;
        if !ms.is_finite() {
            return Err(ConvertError::Invalid("Date", "Invalid Date".into()));
        }
        limits.grow(8)?;
        // A valid time value is an integer within ±8.64e15: the cast is exact.
        return Ok(Some(Bson::DateTime(DateTime::from_millis(ms as i64))));
    }
    // SAFETY: as for `JS_IsDate`.
    if unsafe { qjs::JS_IsRegExp(raw) } {
        let parts: Array = js.call("regexParts", (obj.clone(),))?;
        let pattern: String = parts.get(0)?;
        let options: String = parts.get(1)?;
        return regex(&pattern, &options, limits).map(Some);
    }
    Ok(None)
}

/// Whether `obj` has an own property `key` (the [`BRAND`], a cursor's id), enumerable or
/// not.
pub fn has_own(obj: &Object<'_>, key: &str, limits: &mut Limits<'_>) -> Result<bool, ConvertError> {
    // `contains_key` also sees inherited keys; only an object that has the key somewhere
    // pays for listing its own.
    if !obj.contains_key(key)? {
        return Ok(false);
    }
    for own in obj.own_keys::<String>(Filter::new().string()) {
        limits.visit()?;
        if own? == key {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The BSON value a branded object holds; [`ConvertError::Invalid`] for an unknown brand or
/// content that is not valid for it.
fn branded_to_bson(
    obj: &Object<'_>,
    depth: usize,
    limits: &mut Limits<'_>,
) -> Result<Bson, ConvertError> {
    let tag: Value = obj.get(BRAND)?;
    let brand = tag
        .as_string()
        .map(|s| s.to_string())
        .transpose()?
        .and_then(|t| Brand::from_tag(&t));
    let Some(brand) = brand else {
        return Err(ConvertError::Invalid(BRAND, describe(&tag)));
    };
    let label = brand.label();
    let field = |key: &str| -> Result<Value, ConvertError> { Ok(obj.get(key)?) };
    let text = |key: &str| -> Result<String, ConvertError> { text(&field(key)?, label) };
    let b = match brand {
        Brand::Int => {
            limits.grow(4)?;
            let v = field("value")?;
            let n = v.as_number().filter(|n| {
                n.fract() == 0.0 && *n >= f64::from(i32::MIN) && *n <= f64::from(i32::MAX)
            });
            match n {
                // Integral and in range: the cast is exact.
                Some(n) => Bson::Int32(n as i32),
                None => return Err(ConvertError::Invalid(label, describe(&v))),
            }
        }
        Brand::Oid => {
            limits.grow(12)?;
            Bson::ObjectId(object_id(&text("value")?)?)
        }
        Brand::Long => {
            limits.grow(8)?;
            Bson::Int64(parse_int(&text("value")?, label).map_err(ConvertError::forged)?)
        }
        Brand::Decimal => {
            limits.grow(16)?;
            Bson::Decimal128(decimal(&text("value")?)?)
        }
        Brand::Binary => {
            let subtype =
                whole(&field("subtype")?, label, u8::MAX.into()).map_err(ConvertError::forged)?;
            let bytes = base64(&text("base64")?)?;
            limits.grow(bytes.len() + 5)?;
            // At most `u8::MAX`: the cast is exact.
            binary(subtype as u8, bytes)
        }
        Brand::Timestamp => {
            limits.grow(8)?;
            let max = u32::MAX.into();
            let t = whole(&field("t")?, label, max).map_err(ConvertError::forged)?;
            let i = whole(&field("i")?, label, max).map_err(ConvertError::forged)?;
            // At most `u32::MAX`: the casts are exact.
            Bson::Timestamp(Timestamp {
                time: t as u32,
                increment: i as u32,
            })
        }
        Brand::MinKey => Bson::MinKey,
        Brand::MaxKey => Bson::MaxKey,
        Brand::Regex => return regex(&text("pattern")?, &text("options")?, limits),
        Brand::Other => other(&text("value")?, depth, limits)?,
    };
    Ok(b)
}

/// A BSON regular expression; [`ConvertError::Invalid`] when a part holds a NUL.
fn regex(pattern: &str, options: &str, limits: &mut Limits<'_>) -> Result<Bson, ConvertError> {
    limits.grow(pattern.len() + options.len() + 2)?;
    let label = Brand::Regex.label();
    Ok(Bson::RegularExpression(Regex {
        pattern: pattern
            .try_into()
            .map_err(|_| ConvertError::Invalid(label, quote(pattern)))?,
        options: options
            .try_into()
            .map_err(|_| ConvertError::Invalid(label, quote(options)))?,
    }))
}

/// The value of an `"other"` brand: Extended JSON (canonical, or relaxed) of a type with no
/// JavaScript counterpart.
fn other(json: &str, depth: usize, limits: &mut Limits<'_>) -> Result<Bson, ConvertError> {
    limits.grow(json.len())?;
    let invalid = || ConvertError::Invalid(BRAND, quote(json));
    // serde_json stops at 128 levels, so the parse and the depth count below are bounded.
    let parsed: serde_json::Value = serde_json::from_str(json).map_err(|_| invalid())?;
    let b = Bson::try_from(parsed).map_err(|_| invalid())?;
    match &b {
        Bson::JavaScriptCodeWithScope(c) if depth + nesting(&c.scope) > MAX_DEPTH => {
            Err(ConvertError::TooDeep)
        }
        Bson::Symbol(_)
        | Bson::JavaScriptCode(_)
        | Bson::JavaScriptCodeWithScope(_)
        | Bson::DbPointer(_)
        | Bson::DateTime(_) => Ok(b),
        _ => Err(invalid()),
    }
}

/// How many levels of documents and arrays `d` holds, itself included.
fn nesting(d: &Document) -> usize {
    fn of(b: &Bson) -> usize {
        match b {
            Bson::Document(d) => nesting(d),
            Bson::JavaScriptCodeWithScope(c) => nesting(&c.scope),
            Bson::Array(a) => 1 + a.iter().map(of).max().unwrap_or(0),
            _ => 0,
        }
    }
    1 + d.values().map(of).max().unwrap_or(0)
}

fn array_to_bson<'js>(
    arr: &Array<'js>,
    depth: usize,
    limits: &mut Limits<'_>,
    js: &mut Prelude<'js>,
) -> Result<Vec<Bson>, ConvertError> {
    if depth >= MAX_DEPTH {
        return Err(ConvertError::TooDeep);
    }
    limits.grow(5)?;
    let len = arr.len();
    let mut out = Vec::new();
    for i in 0..len {
        // The element's key (its index in decimal), type byte and NUL.
        limits.grow(decimal_len(i) + 2)?;
        let item: Value = arr.get(i)?;
        let absent = if js.keep_undefined {
            Bson::Undefined
        } else {
            Bson::Null
        };
        out.push(value_to_bson(&item, depth + 1, limits, js)?.unwrap_or(absent));
    }
    Ok(out)
}

fn object_to_document<'js>(
    obj: &Object<'js>,
    depth: usize,
    limits: &mut Limits<'_>,
    js: &mut Prelude<'js>,
) -> Result<Document, ConvertError> {
    if depth >= MAX_DEPTH {
        return Err(ConvertError::TooDeep);
    }
    limits.grow(5)?;
    let mut out = Document::new();
    for key in obj.keys::<Atom>() {
        let key = key?;
        let item: Value = obj.get(key.clone())?;
        let name = key.to_string()?;
        limits.grow(name.len() + 2)?;
        match value_to_bson(&item, depth + 1, limits, js)? {
            Some(b) => {
                out.insert(name, b);
            }
            None if js.keep_undefined => {
                out.insert(name, Bson::Undefined);
            }
            None => {}
        }
    }
    Ok(out)
}

fn decimal_len(mut n: usize) -> usize {
    let mut len = 1;
    while n >= 10 {
        n /= 10;
        len += 1;
    }
    len
}

/// Builds, as JavaScript, the value of the shell constructor `name` (`ObjectId`,
/// `ISODate`, `NumberInt`, `NumberLong`, `NumberDecimal`, `UUID`, `BinData`, `Timestamp`,
/// `MinKey`, `MaxKey`) from its arguments; an `undefined` argument counts as missing.
///
/// `ObjectId()`, `UUID()` and `ISODate()` without an argument are a new id, a random UUID
/// and now; the numbers without one are zero. `"new NumberInt"` is `NumberInt` called with
/// `new`: a branded `"int"` object instead of a number, which `new` would discard for an
/// empty `this`. A wrong argument (or an unknown `name`) is [`ConvertError::Invalid`], a
/// number that does not fit [`ConvertError::OutOfRange`].
pub fn construct<'js>(
    ctx: &Ctx<'js>,
    name: &str,
    args: &[Value<'js>],
    limits: &mut Limits<'_>,
) -> Result<Value<'js>, ConvertError> {
    let mut js = Prelude::new(ctx.clone());
    match name {
        "new NumberInt" => match constructed("NumberInt", args)? {
            Bson::Int32(n) => branded(
                &mut js,
                Brand::Int,
                [("value", Value::new_int(ctx.clone(), n))],
            ),
            b => bson_to_js(ctx, &b, 0, limits, &mut js),
        },
        _ => bson_to_js(ctx, &constructed(name, args)?, 0, limits, &mut js),
    }
}

/// The BSON value of [`construct`].
fn constructed(name: &str, args: &[Value<'_>]) -> Result<Bson, ConvertError> {
    let arg = |i: usize| args.get(i).filter(|v| !v.is_undefined());
    let required = |i: usize, label: &'static str| {
        arg(i).ok_or_else(|| ConvertError::Invalid(label, "undefined".into()))
    };
    Ok(match name {
        "ObjectId" => Bson::ObjectId(match arg(0) {
            None => ObjectId::new(),
            Some(v) => object_id(&text(v, Brand::Oid.label())?)?,
        }),
        "ISODate" => Bson::DateTime(match arg(0) {
            None => DateTime::now(),
            Some(v) => iso_date(&text(v, "ISODate")?)?,
        }),
        "NumberInt" => Bson::Int32(match arg(0) {
            None => 0,
            Some(v) => int(v, "NumberInt")?,
        }),
        "NumberLong" => Bson::Int64(match arg(0) {
            None => 0,
            Some(v) if v.is_big_int() => bigint(v)?,
            Some(v) => int(v, Brand::Long.label())?,
        }),
        "NumberDecimal" => Bson::Decimal128(match arg(0) {
            None => decimal("0")?,
            Some(v) if v.is_number() => decimal(&v.get::<Coerced<String>>()?.0)?,
            Some(v) => decimal(&text(v, Brand::Decimal.label())?)?,
        }),
        "UUID" => {
            let uuid = match arg(0) {
                None => bson::Uuid::new(),
                Some(v) => {
                    let s = text(v, "UUID")?;
                    bson::Uuid::parse_str(&s)
                        .map_err(|_| ConvertError::Invalid("UUID", quote(&s)))?
                }
            };
            binary(BinarySubtype::Uuid.into(), uuid.bytes().to_vec())
        }
        "BinData" => {
            let label = Brand::Binary.label();
            let subtype = whole(required(0, label)?, label, u8::MAX.into())?;
            let bytes = base64(&text(required(1, label)?, label)?)?;
            // At most `u8::MAX`: the cast is exact.
            binary(subtype as u8, bytes)
        }
        "Timestamp" => {
            let label = Brand::Timestamp.label();
            let part = |i| arg(i).map_or(Ok(0), |v| whole(v, label, u32::MAX.into()));
            // At most `u32::MAX`: the casts are exact.
            Bson::Timestamp(Timestamp {
                time: part(0)? as u32,
                increment: part(1)? as u32,
            })
        }
        "MinKey" => Bson::MinKey,
        "MaxKey" => Bson::MaxKey,
        _ => return Err(ConvertError::Invalid("__dbtui.bson", quote(name))),
    })
}

/// A string argument or content; anything else is [`ConvertError::Invalid`].
fn text(v: &Value<'_>, label: &'static str) -> Result<String, ConvertError> {
    match v.as_string() {
        Some(s) => Ok(s.to_string()?),
        None => Err(ConvertError::Invalid(label, describe(v))),
    }
}

/// An integer from a number (truncated) or a string of decimal digits.
fn int<T>(v: &Value<'_>, label: &'static str) -> Result<T, ConvertError>
where
    T: TryFrom<i64> + std::str::FromStr<Err = std::num::ParseIntError>,
{
    if let Some(s) = v.as_string() {
        return parse_int(&s.to_string()?, label);
    }
    let Some(n) = v.as_number().filter(|n| n.is_finite()) else {
        return Err(ConvertError::Invalid(label, describe(v)));
    };
    let out_of_range = || ConvertError::OutOfRange(label, shorten(&n.to_string()));
    // `i64::MIN` is -2⁶³ exactly; 2⁶³ is the first value past `i64::MAX`.
    let n = n.trunc();
    if !(-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&n) {
        return Err(out_of_range());
    }
    // Integral and in range: the cast is exact.
    T::try_from(n as i64).map_err(|_| out_of_range())
}

/// Decimal digits as an integer: overflow is [`ConvertError::OutOfRange`], anything else
/// that does not parse [`ConvertError::Invalid`].
fn parse_int<T>(s: &str, label: &'static str) -> Result<T, ConvertError>
where
    T: std::str::FromStr<Err = std::num::ParseIntError>,
{
    use std::num::IntErrorKind::{NegOverflow, PosOverflow};
    s.parse()
        .map_err(|e: std::num::ParseIntError| match e.kind() {
            PosOverflow | NegOverflow => ConvertError::OutOfRange(label, shorten(s)),
            _ => ConvertError::Invalid(label, quote(s)),
        })
}

/// A whole number from 0 to `max`.
fn whole(v: &Value<'_>, label: &'static str, max: u64) -> Result<u64, ConvertError> {
    let Some(n) = v.as_number().filter(|n| n.fract() == 0.0) else {
        return Err(ConvertError::Invalid(label, describe(v)));
    };
    // `max` is at most `u32::MAX`: exact as a float, and an `n` within it casts exactly.
    if n < 0.0 || n > max as f64 {
        return Err(ConvertError::OutOfRange(label, n.to_string()));
    }
    Ok(n as u64)
}

fn object_id(hex: &str) -> Result<ObjectId, ConvertError> {
    ObjectId::parse_str(hex).map_err(|_| ConvertError::Invalid(Brand::Oid.label(), quote(hex)))
}

fn decimal(s: &str) -> Result<Decimal128, ConvertError> {
    s.parse()
        .map_err(|_| ConvertError::Invalid(Brand::Decimal.label(), quote(s)))
}

fn base64(s: &str) -> Result<Vec<u8>, ConvertError> {
    BASE64
        .decode(s)
        .map_err(|_| ConvertError::Invalid(Brand::Binary.label(), quote(s)))
}

fn binary(subtype: u8, bytes: Vec<u8>) -> Bson {
    Bson::Binary(Binary {
        subtype: BinarySubtype::from(subtype),
        bytes,
    })
}

/// A date as `ISODate` reads it: RFC 3339, or a date and time without an offset (UTC), or
/// a date alone (midnight UTC).
fn iso_date(s: &str) -> Result<DateTime, ConvertError> {
    let ms = s
        .parse::<jiff::Timestamp>()
        .ok()
        .or_else(|| {
            let civil = s.parse::<jiff::civil::DateTime>().ok()?;
            jiff::tz::Offset::UTC.to_timestamp(civil).ok()
        })
        .map(|ts| ts.as_millisecond())
        .ok_or_else(|| ConvertError::Invalid("ISODate", quote(s)))?;
    Ok(DateTime::from_millis(ms))
}

/// An offending value for an error message: a string quoted, a number as it is, any other
/// value its type name.
fn describe(v: &Value<'_>) -> String {
    if let Some(s) = v.as_string().and_then(|s| s.to_string().ok()) {
        return quote(&s);
    }
    if let Some(n) = v.as_number() {
        return shorten(&n.to_string());
    }
    v.type_name().to_string()
}

/// `s` in double quotes, cut at [`QUOTE_MAX`] characters.
fn quote(s: &str) -> String {
    serde_json::to_string(&shorten(s)).unwrap_or_default()
}

/// `s` cut at [`QUOTE_MAX`] characters, with an ellipsis when cut.
fn shorten(s: &str) -> String {
    match s.char_indices().nth(QUOTE_MAX) {
        Some((at, _)) => format!("{}…", &s[..at]),
        None => s.to_string(),
    }
}

/// Converts BSON to a JavaScript value (the module documentation has the mapping);
/// documents keep their key order.
///
/// Needs the prelude's record of types for every type that is not a number, string,
/// boolean, `null`, `undefined`, document or array.
pub fn to_js<'js>(
    ctx: &Ctx<'js>,
    b: &Bson,
    limits: &mut Limits<'_>,
) -> Result<Value<'js>, ConvertError> {
    let mut js = Prelude::new(ctx.clone());
    bson_to_js(ctx, b, 0, limits, &mut js)
}

fn bson_to_js<'js>(
    ctx: &Ctx<'js>,
    b: &Bson,
    depth: usize,
    limits: &mut Limits<'_>,
    js: &mut Prelude<'js>,
) -> Result<Value<'js>, ConvertError> {
    limits.visit()?;
    let string = |s: &str| -> Result<Value<'js>, ConvertError> {
        Ok(rquickjs::String::from_str(ctx.clone(), s)?.into_value())
    };
    Ok(match b {
        Bson::Null => Value::new_null(ctx.clone()),
        Bson::Undefined => Value::new_undefined(ctx.clone()),
        Bson::Boolean(v) => Value::new_bool(ctx.clone(), *v),
        Bson::Int32(v) => Value::new_int(ctx.clone(), *v),
        Bson::Double(v) => Value::new_float(ctx.clone(), *v),
        Bson::String(s) => string(s)?,
        Bson::Array(items) => {
            if depth >= MAX_DEPTH {
                return Err(ConvertError::TooDeep);
            }
            let arr = Array::new(ctx.clone())?;
            for (i, item) in items.iter().enumerate() {
                let v = bson_to_js(ctx, item, depth + 1, limits, js)?;
                arr.as_object().prop(i as u32, field(v))?;
            }
            arr.into_value()
        }
        Bson::Document(d) => {
            if depth >= MAX_DEPTH {
                return Err(ConvertError::TooDeep);
            }
            let obj = Object::new(ctx.clone())?;
            for (k, item) in d {
                let v = bson_to_js(ctx, item, depth + 1, limits, js)?;
                obj.prop(k.as_str(), field(v))?;
            }
            obj.into_value()
        }
        Bson::Int64(n) => branded(js, Brand::Long, [("value", string(&n.to_string())?)])?,
        Bson::Decimal128(d) => branded(js, Brand::Decimal, [("value", string(&d.to_string())?)])?,
        Bson::ObjectId(oid) => branded(js, Brand::Oid, [("value", string(&oid.to_hex())?)])?,
        Bson::Binary(bin) => branded(
            js,
            Brand::Binary,
            [
                (
                    "subtype",
                    Value::new_int(ctx.clone(), u8::from(bin.subtype).into()),
                ),
                ("base64", string(&BASE64.encode(&bin.bytes))?),
            ],
        )?,
        Bson::Timestamp(t) => branded(
            js,
            Brand::Timestamp,
            [
                ("t", Value::new_number(ctx.clone(), t.time.into())),
                ("i", Value::new_number(ctx.clone(), t.increment.into())),
            ],
        )?,
        Bson::MinKey => branded(js, Brand::MinKey, [])?,
        Bson::MaxKey => branded(js, Brand::MaxKey, [])?,
        Bson::DateTime(d) => {
            let ms = d.timestamp_millis();
            if ms.unsigned_abs() <= JS_DATE_MAX {
                // Within ±8.64e15, below 2⁵³: exact as a float.
                js.call("newDate", (ms as f64,))?
            } else {
                branded(js, Brand::Other, [("value", string(&canonical(b))?)])?
            }
        }
        Bson::RegularExpression(r) => {
            let (pattern, options) = (r.pattern.as_str(), r.options.as_str());
            let native: Value = if options.chars().all(|c| "imsu".contains(c)) {
                js.call("newRegExp", (pattern, options))?
            } else {
                Value::new_null(ctx.clone())
            };
            if native.is_null() {
                branded(
                    js,
                    Brand::Regex,
                    [("pattern", string(pattern)?), ("options", string(options)?)],
                )?
            } else {
                native
            }
        }
        Bson::Symbol(_)
        | Bson::JavaScriptCode(_)
        | Bson::JavaScriptCodeWithScope(_)
        | Bson::DbPointer(_) => branded(js, Brand::Other, [("value", string(&canonical(b))?)])?,
    })
}

/// A field of a document or an element of an array: defined, not assigned, so that a key
/// `__proto__` is a field like any other and no setter of `Object.prototype` or
/// `Array.prototype` runs.
fn field(v: Value<'_>) -> Property<Value<'_>> {
    Property::from(v).writable().enumerable().configurable()
}

/// The content of an `"other"` brand: canonical Extended JSON, which keeps every type (the
/// relaxed form turns a scope's Int64 into a number and writes a date past year 9999 as
/// 9999-12-31). A scope's keys come back sorted (`serde_json` sorts them).
fn canonical(b: &Bson) -> String {
    b.clone().into_canonical_extjson().to_string()
}

/// A new object of `brand`'s prototype with its brand and `content` as own, non-enumerable,
/// read-only properties.
fn branded<'js, const N: usize>(
    js: &mut Prelude<'js>,
    brand: Brand,
    content: [(&str, Value<'js>); N],
) -> Result<Value<'js>, ConvertError> {
    let proto = js.proto(brand)?;
    let obj = Object::new_proto(js.ctx.clone(), Some(&proto))?;
    obj.prop(BRAND, Property::from(brand.tag()))?;
    for (key, value) in content {
        obj.prop(key, Property::from(value))?;
    }
    Ok(obj.into_value())
}

#[cfg(test)]
mod tests {
    use bson::doc;
    use rquickjs::{Context, Runtime};

    use super::super::tests::test_support::with_prelude;
    use super::*;

    #[test]
    fn every_bson_type_comes_back_from_javascript() {
        let pointer = Bson::try_from(serde_json::json!({
            "$dbPointer": {"$ref": "c", "$id": {"$oid": "65f0a1b2c3d4e5f6a7b8c9d0"}}
        }))
        .unwrap();
        let regex = |pattern: &str, options: &str| {
            Bson::RegularExpression(Regex {
                pattern: pattern.try_into().unwrap(),
                options: options.try_into().unwrap(),
            })
        };
        let d = doc! {
            "long": i64::MIN,
            "dec": Bson::Decimal128("-1.5E+10".parse().unwrap()),
            "oid": ObjectId::parse_str("65f0a1b2c3d4e5f6a7b8c9d0").unwrap(),
            "bin": binary(0, vec![0, 255]),
            "uuid": binary(4, vec![7; 16]),
            "user": binary(0x80, vec![]),
            "ts": Timestamp { time: u32::MAX, increment: 0 },
            "min": Bson::MinKey,
            "max": Bson::MaxKey,
            "date": DateTime::from_millis(-1),
            "far": DateTime::MAX,
            "re": regex("a.b", "imsu"),
            "rex": regex("a b", "x"),
            "rebad": regex("(?i)a", ""),
            "sym": Bson::Symbol("s".into()),
            "code": Bson::JavaScriptCode("f()".into()),
            "scope": Bson::JavaScriptCodeWithScope(bson::JavaScriptCodeWithScope {
                code: "g()".into(),
                scope: doc! {"a": 1},
            }),
            "ptr": pointer,
            "nested": [{"k": 5i64}],
        };
        with_prelude(|ctx| {
            let stop = Interrupter::new();
            let v = to_js(&ctx, &Bson::Document(d.clone()), &mut Limits::new(&stop, 1)).unwrap();
            let back = to_bson(&v, &mut Limits::new(&stop, 1)).unwrap();
            assert_eq!(back, Some(Bson::Document(d)));
            // What scripts see.
            ctx.globals().set("v", v).unwrap();
            for js in [
                "v.long instanceof NumberLong && v.long.value === '-9223372036854775808'",
                "v.dec instanceof NumberDecimal && v.oid instanceof ObjectId",
                "v.uuid instanceof UUID && v.uuid.subtype === 4 && v.bin.base64 === 'AP8='",
                "v.ts.t === 4294967295 && v.min instanceof MinKey && v.max instanceof MaxKey",
                "v.date instanceof Date && v.date.getTime() === -1",
                "v.re instanceof RegExp && v.re.flags === 'imsu' && v.re.source === 'a.b'",
                "v.rex.__bson === 'regex' && v.rex.options === 'x'",
                "v.rebad.__bson === 'regex' && v.far.__bson === 'other'",
                "v.sym.__bson === 'other' && v.sym.value === '{\"$symbol\":\"s\"}'",
                "Object.keys(v.oid).length === 0 && String(v.ts) === '{\"$timestamp\":{\"t\":4294967295,\"i\":0}}'",
            ] {
                assert!(ctx.eval::<bool, _>(js).unwrap(), "{js}");
            }
        });
    }

    #[test]
    fn branded_values_keep_the_limits() {
        with_prelude(|ctx| {
            let stop = Interrupter::new();
            let convert = |js: &str| {
                let v: Value = ctx.eval(js).unwrap();
                to_bson(&v, &mut Limits::new(&stop, 1))
            };
            // The scope counts as a document in the code's place.
            let scope = |levels: usize| {
                format!(
                    "({{__bson: 'other', value: JSON.stringify({{$code: 'f', $scope: {}}})}})",
                    "{a: ".repeat(levels) + "1" + &"}".repeat(levels)
                )
            };
            assert!(convert(&scope(MAX_DEPTH)).is_ok());
            assert!(matches!(
                convert(&scope(MAX_DEPTH + 1)),
                Err(ConvertError::TooDeep)
            ));
            assert!(matches!(
                convert("({__bson: 'binary', subtype: 0, base64: 'AAAA'.repeat(6 << 20)})"),
                Err(ConvertError::TooLarge)
            ));
            assert!(matches!(
                convert("Array.from({length: 5000}, () => /a/)").map(|_| ()),
                Ok(())
            ));
            stop.interrupt(1);
            assert!(matches!(
                convert("Array.from({length: 5000}, () => NumberLong(1))"),
                Err(ConvertError::Cancelled)
            ));
        });
    }

    #[test]
    fn invalid_values_name_their_type() {
        with_prelude(|ctx| {
            let stop = Interrupter::new();
            let v: Value = ctx.eval("({__bson: 'oid', value: 'zz'})").unwrap();
            let err = to_bson(&v, &mut Limits::new(&stop, 1)).unwrap_err();
            assert!(
                matches!(&err, ConvertError::Invalid("ObjectId", v) if v == "\"zz\""),
                "{err:?}"
            );
            let v: Value = ctx.eval("2n ** 64n").unwrap();
            let err = to_bson(&v, &mut Limits::new(&stop, 1)).unwrap_err();
            assert!(
                matches!(&err, ConvertError::OutOfRange("NumberLong", v) if v == "18446744073709551616"),
                "{err:?}"
            );
            assert_eq!(
                err.message().unwrap(),
                trf(
                    Msg::MongoBsonOutOfRange,
                    &[("type", &"NumberLong"), ("value", &"18446744073709551616")]
                )
            );
        });
        assert_eq!(
            shorten(&"x".repeat(100)),
            format!("{}…", "x".repeat(QUOTE_MAX))
        );
    }

    #[test]
    fn bson_round_trips_through_javascript() {
        let rt = Runtime::new().unwrap();
        let ctx = Context::full(&rt).unwrap();
        let stop = Interrupter::new();
        let d = doc! {
            "b": 1, "a": "é", "n": null, "f": 1.5, "t": true,
            "arr": [1, {"z": [2.5, "x"]}], "nested": {"k": false},
        };
        ctx.with(|ctx| {
            let v = to_js(&ctx, &Bson::Document(d.clone()), &mut Limits::new(&stop, 1)).unwrap();
            let back = to_bson(&v, &mut Limits::new(&stop, 1)).unwrap();
            assert_eq!(back, Some(Bson::Document(d)));
        });
    }

    #[test]
    fn deep_bson_is_refused_and_interrupts_are_seen() {
        let rt = Runtime::new().unwrap();
        let ctx = Context::full(&rt).unwrap();
        let stop = Interrupter::new();
        let mut deep = Bson::Int32(1);
        for _ in 0..=MAX_DEPTH {
            deep = Bson::Array(vec![deep]);
        }
        ctx.with(|ctx| {
            let r = to_js(&ctx, &deep, &mut Limits::new(&stop, 1));
            assert!(matches!(r, Err(ConvertError::TooDeep)));
            let big: Value = ctx.eval("Array.from({length: 5000}, (_, i) => i)").unwrap();
            stop.interrupt(1);
            let r = to_bson(&big, &mut Limits::new(&stop, 1));
            assert!(matches!(r, Err(ConvertError::Cancelled)));
            // A later generation converts.
            let r = to_bson(&big, &mut Limits::new(&stop, 2)).unwrap().unwrap();
            assert!(matches!(r, Bson::Array(v) if v.len() == 5000));
        });
    }
}
