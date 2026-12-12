//! JavaScript values to BSON and back.
//!
//! Every conversion is bounded (Global Constraints): nesting deeper than [`MAX_DEPTH`]
//! (which is also how a cyclic value ends) and, from JavaScript, a value larger than
//! [`MAX_BSON`] stop it with an error instead of overflowing the engine thread's stack or
//! eating its memory, and every 1024 visited values it looks at the [`Interrupter`], so a
//! cancel stops a large conversion too. Reading an object can run JavaScript (getters,
//! proxy traps); the caller holds no engine state borrowed while converting.
//!
//! The types with no plain JavaScript counterpart (`ObjectId`, `NumberLong`, dates, regular
//! expressions, `BigInt`, ...) are not converted yet: they are a [`ConvertError::Unsupported`].

use bson::{Bson, Document};
use rquickjs::{Array, Atom, Ctx, Object, Type, Value};

use super::Interrupter;
use crate::db::mongo::convert::{bson_type_name, MAX_BSON, MAX_DEPTH};
use crate::db::DbError;
use crate::i18n::{trf, Msg};

/// How often, in visited values, a conversion looks at the interrupter.
const CHECK_EVERY: usize = 1024;

/// Why a conversion stopped.
#[derive(Debug)]
pub enum ConvertError {
    /// The value is nested deeper than [`MAX_DEPTH`], or refers to itself.
    TooDeep,
    /// The value is larger than [`MAX_BSON`].
    TooLarge,
    /// The value has no BSON form (or no JavaScript form); holds its type name.
    Unsupported(&'static str),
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

/// Converts a JavaScript value to BSON; `None` for `undefined`.
///
/// Numbers that are integers fitting in 32 bits become `Int32` (`-0` and the rest
/// `Double`); arrays are read by index (`length`, not the iterator), with `undefined` and
/// holes as `null`; other objects by their own enumerable string keys in JavaScript order,
/// leaving out keys whose value is `undefined`. Functions, symbols and the types listed in
/// the module documentation are [`ConvertError::Unsupported`].
pub fn to_bson(v: &Value<'_>, limits: &mut Limits<'_>) -> Result<Option<Bson>, ConvertError> {
    value_to_bson(v, 0, limits)
}

fn value_to_bson(
    v: &Value<'_>,
    depth: usize,
    limits: &mut Limits<'_>,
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
            Bson::Array(array_to_bson(arr, depth, limits)?)
        }
        Type::Object | Type::Proxy | Type::Exception => {
            let Some(obj) = v.as_object() else {
                return Err(ConvertError::Unsupported("object"));
            };
            Bson::Document(object_to_document(obj, depth, limits)?)
        }
        Type::Function | Type::Constructor => return Err(ConvertError::Unsupported("function")),
        Type::Symbol => return Err(ConvertError::Unsupported("symbol")),
        Type::BigInt => return Err(ConvertError::Unsupported("bigint")),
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

fn array_to_bson(
    arr: &Array<'_>,
    depth: usize,
    limits: &mut Limits<'_>,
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
        out.push(value_to_bson(&item, depth + 1, limits)?.unwrap_or(Bson::Null));
    }
    Ok(out)
}

fn object_to_document(
    obj: &Object<'_>,
    depth: usize,
    limits: &mut Limits<'_>,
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
        if let Some(b) = value_to_bson(&item, depth + 1, limits)? {
            out.insert(name, b);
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

/// Converts BSON to a JavaScript value: numbers, strings, booleans, `null`, `undefined`,
/// documents (keys in order) and arrays. The other BSON types are
/// [`ConvertError::Unsupported`] for now.
pub fn to_js<'js>(
    ctx: &Ctx<'js>,
    b: &Bson,
    limits: &mut Limits<'_>,
) -> Result<Value<'js>, ConvertError> {
    bson_to_js(ctx, b, 0, limits)
}

fn bson_to_js<'js>(
    ctx: &Ctx<'js>,
    b: &Bson,
    depth: usize,
    limits: &mut Limits<'_>,
) -> Result<Value<'js>, ConvertError> {
    limits.visit()?;
    Ok(match b {
        Bson::Null => Value::new_null(ctx.clone()),
        Bson::Undefined => Value::new_undefined(ctx.clone()),
        Bson::Boolean(v) => Value::new_bool(ctx.clone(), *v),
        Bson::Int32(v) => Value::new_int(ctx.clone(), *v),
        Bson::Double(v) => Value::new_float(ctx.clone(), *v),
        Bson::String(s) => rquickjs::String::from_str(ctx.clone(), s)?.into_value(),
        Bson::Array(items) => {
            if depth >= MAX_DEPTH {
                return Err(ConvertError::TooDeep);
            }
            let arr = Array::new(ctx.clone())?;
            for (i, item) in items.iter().enumerate() {
                arr.set(i, bson_to_js(ctx, item, depth + 1, limits)?)?;
            }
            arr.into_value()
        }
        Bson::Document(d) => {
            if depth >= MAX_DEPTH {
                return Err(ConvertError::TooDeep);
            }
            let obj = Object::new(ctx.clone())?;
            for (k, item) in d {
                obj.set(k.as_str(), bson_to_js(ctx, item, depth + 1, limits)?)?;
            }
            obj.into_value()
        }
        other => return Err(ConvertError::Unsupported(bson_type_name(other))),
    })
}

#[cfg(test)]
mod tests {
    use bson::doc;
    use rquickjs::{Context, Runtime};

    use super::*;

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
            let unsupported = to_js(&ctx, &Bson::MinKey, &mut Limits::new(&stop, 1));
            assert!(matches!(
                unsupported,
                Err(ConvertError::Unsupported("minKey"))
            ));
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
