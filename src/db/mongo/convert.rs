//! BSON to grid values and columns, the relaxed Extended JSON writer, and grid rows of
//! documents back to Extended JSON ([`document_json`]).
//!
//! The writer is the single implementation of Extended JSON output in the app. It keeps the
//! key order of documents (`Bson::into_relaxed_extjson` goes through `serde_json::Map`, which
//! sorts keys), so documents and arrays are written here and only one-key leaves are delegated
//! to `bson`.

use std::collections::HashMap;
use std::fmt::Write as _;

use bson::oid::ObjectId;
use bson::spec::BinarySubtype;
use bson::{Binary, Bson, DateTime, Decimal128, Document};

use crate::db::types::{Column, Value};
use crate::export::{json_or_string, json_string};

/// Maximum nesting depth converted or written, as in the MongoDB server.
pub const MAX_DEPTH: usize = 100;

/// Maximum size in bytes of a converted or written document (the MongoDB document limit).
pub const MAX_BSON: usize = 16 << 20;

/// Returns the name MongoDB's `$type` operator uses for the BSON type of `b`.
pub fn bson_type_name(b: &Bson) -> &'static str {
    match b {
        Bson::Double(_) => "double",
        Bson::String(_) => "string",
        Bson::Document(_) => "object",
        Bson::Array(_) => "array",
        Bson::Binary(_) => "binData",
        Bson::Undefined => "undefined",
        Bson::ObjectId(_) => "objectId",
        Bson::Boolean(_) => "bool",
        Bson::DateTime(_) => "date",
        Bson::Null => "null",
        Bson::RegularExpression(_) => "regex",
        Bson::JavaScriptCode(_) | Bson::JavaScriptCodeWithScope(_) => "javascript",
        Bson::Symbol(_) => "symbol",
        Bson::Int32(_) => "int",
        Bson::Timestamp(_) => "timestamp",
        Bson::Int64(_) => "long",
        Bson::Decimal128(_) => "decimal",
        Bson::MinKey => "minKey",
        Bson::MaxKey => "maxKey",
        Bson::DbPointer(_) => "dbPointer",
    }
}

/// Converts a BSON value to the grid value shown in a cell.
///
/// Documents and arrays become compact relaxed Extended JSON, dates become ISO 8601 in UTC,
/// and types with no grid counterpart (object ids, timestamps, regular expressions, ...) are
/// rendered as text.
pub fn to_value(b: &Bson) -> Value {
    match b {
        Bson::Null => Value::Null,
        Bson::Boolean(v) => Value::Bool(*v),
        Bson::Int32(v) => Value::Int(i64::from(*v)),
        Bson::Int64(v) => Value::Int(*v),
        Bson::Double(v) => Value::Float(*v),
        Bson::Decimal128(v) => Value::Decimal(v.to_string()),
        Bson::String(v) => Value::Text(v.clone()),
        Bson::DateTime(d) => match iso_date(d.timestamp_millis()) {
            Some(s) => Value::Timestamp(s),
            None => Value::Other(relaxed_json(b)),
        },
        Bson::ObjectId(oid) => Value::Other(format!("ObjectId(\"{}\")", oid.to_hex())),
        Bson::Binary(bin) => binary_value(b, bin),
        Bson::Document(_) | Bson::Array(_) => Value::Json(relaxed_json(b)),
        _ => Value::Other(relaxed_json(b)),
    }
}

fn binary_value(b: &Bson, bin: &Binary) -> Value {
    match bin.subtype {
        BinarySubtype::Uuid if bin.bytes.len() == 16 => {
            let h: String = bin.bytes.iter().map(|x| format!("{x:02x}")).collect();
            Value::Uuid(format!(
                "{}-{}-{}-{}-{}",
                &h[0..8],
                &h[8..12],
                &h[12..16],
                &h[16..20],
                &h[20..32]
            ))
        }
        BinarySubtype::Generic => Value::Bytes(bin.bytes.clone()),
        _ => Value::Json(relaxed_json(b)),
    }
}

/// Formats epoch milliseconds as `2026-12-12T10:00:00.000Z`; `None` outside years 0000-9999.
fn iso_date(ms: i64) -> Option<String> {
    // 0000-01-01T00:00:00Z ..= 9999-12-31T23:59:59.999Z.
    if !(-62_167_219_200_000..=253_402_300_799_999).contains(&ms) {
        return None;
    }
    let ts = jiff::Timestamp::from_millisecond(ms).ok()?;
    Some(ts.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
}

/// Writes one BSON value as compact relaxed Extended JSON, keeping document key order.
///
/// Nesting deeper than [`MAX_DEPTH`] is replaced by `"…"`, and once the output passes
/// [`MAX_BSON`] bytes the remaining values are too, so the writer never fails and always
/// produces valid JSON. For an indented form use `crate::export::pretty_json` on the result.
pub fn relaxed_json(b: &Bson) -> String {
    let mut out = String::new();
    write_value(&mut out, b, 0);
    out
}

/// Writes a document as compact relaxed Extended JSON, keeping key order.
///
/// Same limits and output rules as [`relaxed_json`].
pub fn relaxed_json_document(d: &Document) -> String {
    let mut out = String::new();
    write_document(&mut out, d, 0);
    out
}

fn write_str(out: &mut String, s: &str) {
    // Serializing a `&str` cannot fail.
    out.push_str(&serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into()));
}

fn write_document(out: &mut String, d: &Document, depth: usize) {
    if depth > MAX_DEPTH || out.len() > MAX_BSON {
        out.push_str("\"…\"");
        return;
    }
    out.push('{');
    for (i, (k, v)) in d.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        write_str(out, k);
        out.push(':');
        write_value(out, v, depth + 1);
    }
    out.push('}');
}

fn write_value(out: &mut String, b: &Bson, depth: usize) {
    if depth > MAX_DEPTH || out.len() > MAX_BSON {
        out.push_str("\"…\"");
        return;
    }
    match b {
        Bson::Document(d) => write_document(out, d, depth),
        Bson::Array(a) => {
            out.push('[');
            for (i, v) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_value(out, v, depth + 1);
            }
            out.push(']');
        }
        // bson's relaxed `$date` saturates at 9999-12-31 after year 9999 and drops zero
        // milliseconds: years 1970-9999 are written with milliseconds, anything else in the
        // canonical form, as the Extended JSON spec asks. The `.000` is deliberate: it is
        // mongosh's form, and the text view reads a grid date (`iso_date`) the same way.
        Bson::DateTime(d) => {
            let ms = d.timestamp_millis();
            match iso_date(ms).filter(|_| ms >= 0) {
                Some(iso) => {
                    out.push_str("{\"$date\":");
                    write_str(out, &iso);
                    out.push('}');
                }
                None => {
                    let _ = write!(out, "{{\"$date\":{{\"$numberLong\":\"{ms}\"}}}}");
                }
            }
        }
        Bson::Timestamp(t) => {
            let _ = write!(
                out,
                "{{\"$timestamp\":{{\"t\":{},\"i\":{}}}}}",
                t.time, t.increment
            );
        }
        Bson::RegularExpression(r) => {
            out.push_str("{\"$regularExpression\":{\"pattern\":");
            write_str(out, r.pattern.as_str());
            out.push_str(",\"options\":");
            write_str(out, r.options.as_str());
            out.push_str("}}");
        }
        Bson::JavaScriptCodeWithScope(c) => {
            out.push_str("{\"$code\":");
            write_str(out, &c.code);
            out.push_str(",\"$scope\":");
            write_document(out, &c.scope, depth + 1);
            out.push('}');
        }
        // `$binary` and `$dbPointer` have two inner keys that serde_json would sort, so the
        // parts are read back from the relaxed form and written in canonical order.
        Bson::Binary(_) => {
            let v = b.clone().into_relaxed_extjson();
            let inner = &v["$binary"];
            out.push_str("{\"$binary\":{\"base64\":");
            out.push_str(&inner["base64"].to_string());
            out.push_str(",\"subType\":");
            out.push_str(&inner["subType"].to_string());
            out.push_str("}}");
        }
        Bson::DbPointer(_) => {
            let v = b.clone().into_relaxed_extjson();
            let inner = &v["$dbPointer"];
            out.push_str("{\"$dbPointer\":{\"$ref\":");
            out.push_str(&inner["$ref"].to_string());
            out.push_str(",\"$id\":");
            out.push_str(&inner["$id"].to_string());
            out.push_str("}}");
        }
        // One-key leaves: the `bson` crate has the exact relaxed form.
        leaf => out.push_str(&leaf.clone().into_relaxed_extjson().to_string()),
    }
}

/// A row as relaxed Extended JSON, keys `names` in column order, `Missing` left out, so
/// a value keeps its BSON type where JSON has none: `Other("ObjectId(\"…\")")` becomes
/// `{"$oid": …}`, `Timestamp` `{"$date": …}`, `Uuid` `{"$uuid": …}`, `Bytes` `$binary`
/// subtype 00 and `Decimal` `$numberDecimal`; `Json` and any other `Other`
/// text are embedded when they parse as JSON, and are strings otherwise.
/// Compact; the text view indents it with `export::pretty_json`, which keeps
/// the key order, and the JSON exports of documents (`ExportOptions::documents`)
/// write it as it is.
pub fn document_json(names: &[String], row: &[Value]) -> String {
    let mut out = String::from("{");
    let mut first = true;
    for (name, v) in names.iter().zip(row) {
        if matches!(v, Value::Missing) {
            continue;
        }
        if !first {
            out.push(',');
        }
        first = false;
        out.push_str(&json_string(name));
        out.push(':');
        out.push_str(&value_json(v));
    }
    out.push('}');
    out
}

/// One grid value of a document as relaxed Extended JSON: the BSON it came
/// from is rebuilt and written by the app's one Extended JSON writer
/// ([`relaxed_json`]); text that already is Extended JSON is embedded.
fn value_json(v: &Value) -> String {
    let bson = match v {
        Value::Missing | Value::Null => Bson::Null,
        Value::Bool(b) => Bson::Boolean(*b),
        Value::Int(i) => Bson::Int64(*i),
        Value::Float(f) => Bson::Double(*f),
        Value::Decimal(s) => match s.parse::<Decimal128>() {
            Ok(d) => Bson::Decimal128(d),
            Err(_) => return json_string(s),
        },
        Value::Bytes(b) => Bson::Binary(Binary {
            subtype: BinarySubtype::Generic,
            bytes: b.clone(),
        }),
        Value::Timestamp(s) => match s.parse::<jiff::Timestamp>() {
            Ok(ts) => Bson::DateTime(DateTime::from_millis(ts.as_millisecond())),
            Err(_) => return json_string(s),
        },
        // The grid shows the plain UUID; as text it is the shell's `$uuid`.
        Value::Uuid(s) => return format!("{{\"$uuid\":{}}}", json_string(s)),
        Value::Other(s) => match object_id(s) {
            Some(oid) => Bson::ObjectId(oid),
            None => return json_or_string(s),
        },
        Value::Json(s) => return json_or_string(s),
        Value::Text(s) | Value::Date(s) | Value::Time(s) => return json_string(s),
    };
    relaxed_json(&bson)
}

/// The id in `ObjectId("…")`, the grid's text of an object id.
fn object_id(s: &str) -> Option<ObjectId> {
    let hex = s.strip_prefix("ObjectId(\"")?.strip_suffix("\")")?;
    ObjectId::parse_str(hex).ok()
}

/// The columns of a document result and how to turn documents into rows.
///
/// Columns are the top-level keys in the order they first appear, with `_id` first when any
/// document has one. Keys that only show up in later batches are added with [`Shape::admit`].
/// The columns may also be [known](Shape::known) before the documents.
#[derive(Debug, Clone, Default)]
pub struct Shape {
    columns: Vec<Column>,
    index: HashMap<String, usize>,
    /// How many of the columns, the first ones, were known before the documents.
    known: usize,
}

/// The type name of a column given the distinct non-null types seen in it.
fn type_of(seen: &[&'static str]) -> &'static str {
    match seen {
        [] => "null",
        [one] => one,
        _ => "mixed",
    }
}

/// The top-level keys of `docs` in the order they first appear, and the distinct types of each
/// one's values, without `null`.
fn types_in(docs: &[Document]) -> (Vec<&str>, HashMap<&str, Vec<&'static str>>) {
    let mut order: Vec<&str> = Vec::new();
    let mut seen: HashMap<&str, Vec<&'static str>> = HashMap::new();
    for doc in docs {
        for (k, v) in doc {
            let types = seen.entry(k.as_str()).or_insert_with(|| {
                order.push(k.as_str());
                Vec::new()
            });
            let t = bson_type_name(v);
            if t != "null" && !types.contains(&t) {
                types.push(t);
            }
        }
    }
    (order, seen)
}

impl Shape {
    /// Builds the columns from the first batch of documents.
    ///
    /// A column's `type_name` is the BSON type seen, `mixed` when more than one type shows up
    /// (`null` is not counted), and `null` when only nulls were seen.
    pub fn from_first_batch(docs: &[Document]) -> Shape {
        let (mut order, seen) = types_in(docs);
        if let Some(pos) = order.iter().position(|k| *k == "_id") {
            let id = order.remove(pos);
            order.insert(0, id);
        }
        let mut shape = Shape::default();
        for name in order {
            shape.push(name, type_of(&seen[name]));
        }
        shape
    }

    /// The columns `names`, in that order, whatever the documents have: a document without one
    /// has a null there ([`Shape::row`]). Their types are the ones of `docs`, the first batch,
    /// as in [`Shape::from_first_batch`].
    pub fn known(names: &[String], docs: &[Document]) -> Shape {
        let (_, seen) = types_in(docs);
        let mut shape = Shape::default();
        for name in names {
            let types = seen.get(name.as_str()).map_or(&[][..], Vec::as_slice);
            shape.push(name, type_of(types));
        }
        shape.known = names.len();
        shape
    }

    fn push(&mut self, name: &str, type_name: &str) {
        self.index.insert(name.to_string(), self.columns.len());
        self.columns.push(Column {
            name: name.to_string(),
            type_name: type_name.to_string(),
        });
    }

    /// The columns known so far.
    pub fn columns(&self) -> &[Column] {
        &self.columns
    }

    /// Adds the keys of `doc` that have no column yet and returns the new columns.
    ///
    /// Each new column has the type of the value in `doc`.
    pub fn admit(&mut self, doc: &Document) -> Vec<Column> {
        let start = self.columns.len();
        for (k, v) in doc {
            if !self.index.contains_key(k) {
                self.push(k, bson_type_name(v));
            }
        }
        self.columns[start..].to_vec()
    }

    /// Turns a document into a row in column order; a key the document lacks is
    /// [`Value::Missing`], or [`Value::Null`] in a [known](Shape::known) column, and keys with
    /// no column are left out.
    pub fn row(&self, doc: &Document) -> Vec<Value> {
        let absent = |i| match i < self.known {
            true => Value::Null,
            false => Value::Missing,
        };
        self.columns
            .iter()
            .enumerate()
            .map(|(i, c)| doc.get(&c.name).map_or_else(|| absent(i), to_value))
            .collect()
    }
}

/// Lays out non-document values in a single `result` column, one row per value.
///
/// The column type follows the same rule as [`Shape::from_first_batch`].
pub fn scalar_rows(values: &[Bson]) -> (Vec<Column>, Vec<Vec<Value>>) {
    let mut seen: Vec<&'static str> = Vec::new();
    for v in values {
        let t = bson_type_name(v);
        if t != "null" && !seen.contains(&t) {
            seen.push(t);
        }
    }
    let col = Column {
        name: "result".into(),
        type_name: type_of(&seen).into(),
    };
    (
        vec![col],
        values.iter().map(|v| vec![to_value(v)]).collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use bson::{doc, oid::ObjectId, DateTime, Regex, Timestamp};

    /// bson 3 has no public `Regex::new`; its fields are `bson::raw::CString`.
    fn regex(pattern: &str, options: &str) -> Regex {
        Regex {
            pattern: pattern.try_into().unwrap(),
            options: options.try_into().unwrap(),
        }
    }

    #[test]
    fn values_follow_the_spec_table() {
        let oid = ObjectId::parse_str("65f0a1b2c3d4e5f6a7b8c9d0").unwrap();
        let uuid = Binary {
            subtype: BinarySubtype::Uuid,
            bytes: vec![0x12; 16],
        };
        let cases: Vec<(Bson, Value, &str)> = vec![
            (Bson::Null, Value::Null, "null"),
            (Bson::Boolean(true), Value::Bool(true), "bool"),
            (Bson::Int32(42), Value::Int(42), "int"),
            (Bson::Int64(1 << 40), Value::Int(1 << 40), "long"),
            (Bson::Double(2.5), Value::Float(2.5), "double"),
            (
                Bson::Decimal128("10.50".parse().unwrap()),
                Value::Decimal("10.50".into()),
                "decimal",
            ),
            (Bson::String("é".into()), Value::Text("é".into()), "string"),
            (
                Bson::DateTime(DateTime::from_millis(1_797_069_600_000)),
                Value::Timestamp("2026-12-12T10:00:00.000Z".into()),
                "date",
            ),
            (
                Bson::ObjectId(oid),
                Value::Other("ObjectId(\"65f0a1b2c3d4e5f6a7b8c9d0\")".into()),
                "objectId",
            ),
            (
                Bson::Binary(uuid),
                Value::Uuid("12121212-1212-1212-1212-121212121212".into()),
                "binData",
            ),
            (
                Bson::Binary(Binary {
                    subtype: BinarySubtype::Generic,
                    bytes: vec![1, 2],
                }),
                Value::Bytes(vec![1, 2]),
                "binData",
            ),
            (
                Bson::Binary(Binary {
                    subtype: BinarySubtype::UserDefined(0x80),
                    bytes: vec![1, 2],
                }),
                Value::Json(r#"{"$binary":{"base64":"AQI=","subType":"80"}}"#.into()),
                "binData",
            ),
            (
                Bson::Document(doc! {"b": 1, "a": {"$oid_like": "x"}}),
                Value::Json(r#"{"b":1,"a":{"$oid_like":"x"}}"#.into()),
                "object",
            ),
            (
                Bson::Array(vec![Bson::Int32(1), Bson::String("x".into())]),
                Value::Json(r#"[1,"x"]"#.into()),
                "array",
            ),
            (
                Bson::Timestamp(Timestamp {
                    time: 1,
                    increment: 2,
                }),
                Value::Other(r#"{"$timestamp":{"t":1,"i":2}}"#.into()),
                "timestamp",
            ),
            (
                Bson::RegularExpression(regex("a", "i")),
                Value::Other(r#"{"$regularExpression":{"pattern":"a","options":"i"}}"#.into()),
                "regex",
            ),
            (
                Bson::MinKey,
                Value::Other(r#"{"$minKey":1}"#.into()),
                "minKey",
            ),
            (
                Bson::MaxKey,
                Value::Other(r#"{"$maxKey":1}"#.into()),
                "maxKey",
            ),
        ];
        for (b, v, t) in cases {
            assert_eq!(to_value(&b), v, "{b:?}");
            assert_eq!(bson_type_name(&b), t, "{b:?}");
        }
    }

    #[test]
    fn dates_outside_the_iso_range_keep_extended_json() {
        let far = Bson::DateTime(DateTime::from_millis(i64::MAX));
        assert!(matches!(to_value(&far), Value::Other(s) if s.starts_with("{\"$date\"")));
    }

    #[test]
    fn dates_past_year_9999_are_written_canonical() {
        // bson's relaxed `$date` saturates at 9999-12-31 after year 9999.
        let ms = 253_402_300_800_000i64; // 10000-01-01T00:00:00Z
        let far = Bson::DateTime(DateTime::from_millis(ms));
        assert_eq!(
            relaxed_json(&far),
            format!(r#"{{"$date":{{"$numberLong":"{ms}"}}}}"#)
        );
        assert_eq!(
            to_value(&far),
            Value::Other(format!(r#"{{"$date":{{"$numberLong":"{ms}"}}}}"#))
        );
        // Two days earlier (jiff, which formats, stops a day before the end of 9999).
        let late = Bson::DateTime(DateTime::from_millis(ms - 2 * 86_400_000));
        assert_eq!(
            relaxed_json(&late),
            r#"{"$date":"9999-12-30T00:00:00.000Z"}"#
        );
        let before_zero = Bson::DateTime(DateTime::from_millis(-62_167_219_200_001));
        assert_eq!(
            relaxed_json(&before_zero),
            r#"{"$date":{"$numberLong":"-62167219200001"}}"#
        );
        assert_eq!(
            relaxed_json(&Bson::DateTime(DateTime::from_millis(1_797_069_600_000))),
            r#"{"$date":"2026-12-12T10:00:00.000Z"}"#
        );
        // The edges of the relaxed range.
        let date = |ms: i64| relaxed_json(&Bson::DateTime(DateTime::from_millis(ms)));
        assert_eq!(date(0), r#"{"$date":"1970-01-01T00:00:00.000Z"}"#);
        assert_eq!(date(-1), r#"{"$date":{"$numberLong":"-1"}}"#);
        // The last millisecond of 9999 is canonical too: jiff, which formats the ISO
        // form, ends its range about a day before the end of year 9999.
        assert_eq!(
            date(253_402_300_799_999),
            r#"{"$date":{"$numberLong":"253402300799999"}}"#
        );
    }

    fn names(cols: &[Column]) -> Vec<&str> {
        cols.iter().map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn columns_from_the_first_batch_with_id_first() {
        let docs = vec![
            doc! {"n": 1, "_id": 1},
            doc! {"n": "x", "extra": true, "z": null},
        ];
        let shape = Shape::from_first_batch(&docs);
        assert_eq!(names(shape.columns()), ["_id", "n", "extra", "z"]);
        let types: Vec<&str> = shape
            .columns()
            .iter()
            .map(|c| c.type_name.as_str())
            .collect();
        assert_eq!(types, ["int", "mixed", "bool", "null"]);
        assert_eq!(
            shape.row(&docs[1]),
            vec![
                Value::Missing,
                Value::Text("x".into()),
                Value::Bool(true),
                Value::Null
            ]
        );
    }

    #[test]
    fn later_keys_become_more_columns() {
        let mut shape =
            Shape::from_first_batch(&[doc! {"_id": 1, "a": null}, doc! {"_id": 2, "a": 5}]);
        assert_eq!(shape.columns()[1].type_name, "int");
        assert_eq!(
            names(&shape.admit(&doc! {"_id": 3, "late": 1, "later": "x"})),
            ["late", "later"]
        );
        assert!(shape.admit(&doc! {"late": 3}).is_empty());
        assert_eq!(
            shape.row(&doc! {"later": "y"}),
            vec![
                Value::Missing,
                Value::Missing,
                Value::Missing,
                Value::Text("y".into())
            ]
        );
    }

    #[test]
    fn relaxed_json_keeps_key_order_and_canonical_leaves() {
        let d = Bson::Document(
            doc! {"z": 1, "a": {"y": 2i64, "b": [Timestamp { time: 1, increment: 2 }]}},
        );
        assert_eq!(
            relaxed_json(&d),
            r#"{"z":1,"a":{"y":2,"b":[{"$timestamp":{"t":1,"i":2}}]}}"#
        );
        assert_eq!(
            relaxed_json(&Bson::Double(f64::INFINITY)),
            r#"{"$numberDouble":"Infinity"}"#
        );
        let mut deep = Bson::Int32(1);
        for _ in 0..(MAX_DEPTH + 10) {
            deep = Bson::Document(doc! {"d": deep});
        }
        assert!(relaxed_json(&deep).contains("\"…\""));
    }

    #[test]
    fn documents_and_single_values_share_one_writer() {
        let d = doc! {"b": 1, "a": "x"};
        assert_eq!(relaxed_json_document(&d), r#"{"b":1,"a":"x"}"#);
        assert_eq!(relaxed_json_document(&d), relaxed_json(&Bson::Document(d)));
        assert_eq!(relaxed_json(&Bson::String("q\"".into())), r#""q\"""#);
    }

    #[test]
    fn multi_key_leaves_are_written_in_canonical_order() {
        let bin = Bson::Binary(Binary {
            subtype: BinarySubtype::UserDefined(0x80),
            bytes: vec![1, 2],
        });
        assert_eq!(
            relaxed_json(&bin),
            r#"{"$binary":{"base64":"AQI=","subType":"80"}}"#
        );
        let code = Bson::JavaScriptCodeWithScope(bson::JavaScriptCodeWithScope {
            code: "f()".into(),
            scope: doc! {"z": 1, "a": 2},
        });
        assert_eq!(
            relaxed_json(&code),
            r#"{"$code":"f()","$scope":{"z":1,"a":2}}"#
        );
        let ptr = Bson::try_from(serde_json::json!({
            "$dbPointer": {"$ref": "c", "$id": {"$oid": "65f0a1b2c3d4e5f6a7b8c9d0"}}
        }))
        .unwrap();
        assert!(matches!(ptr, Bson::DbPointer(_)));
        assert_eq!(
            relaxed_json(&ptr),
            r#"{"$dbPointer":{"$ref":"c","$id":{"$oid":"65f0a1b2c3d4e5f6a7b8c9d0"}}}"#
        );
    }

    #[test]
    fn scalars_go_in_a_result_column() {
        let (cols, rows) = scalar_rows(&[Bson::Int32(1), Bson::Null, Bson::Int32(2)]);
        assert_eq!(
            (names(&cols), cols[0].type_name.as_str()),
            (vec!["result"], "int")
        );
        assert_eq!(
            rows,
            vec![vec![Value::Int(1)], vec![Value::Null], vec![Value::Int(2)]]
        );
    }

    #[test]
    fn documents_come_back_as_extended_json() {
        let keys = ["_id", "n", "at", "u", "sub", "gone"].map(String::from);
        let row = [
            Value::Other("ObjectId(\"65f0a1b2c3d4e5f6a7b8c9d0\")".into()),
            Value::Int(1),
            Value::Timestamp("2026-12-12T10:00:00.000Z".into()),
            Value::Uuid("12121212-1212-1212-1212-121212121212".into()),
            Value::Json("{\"a\":[1,2]}".into()),
            Value::Missing,
        ];
        assert_eq!(
            document_json(&keys, &row),
            concat!(
                r#"{"_id":{"$oid":"65f0a1b2c3d4e5f6a7b8c9d0"},"n":1,"at":{"$date":"2026-12-12T10:00:00.000Z"},"#,
                r#""u":{"$uuid":"12121212-1212-1212-1212-121212121212"},"sub":{"a":[1,2]}}"#,
            )
        );
        let other = ["d", "b", "x"].map(String::from);
        let row = [
            Value::Decimal("10.50".into()),
            Value::Bytes(vec![1, 2]),
            Value::Other("not json".into()),
        ];
        assert_eq!(
            document_json(&other, &row),
            r#"{"d":{"$numberDecimal":"10.50"},"b":{"$binary":{"base64":"AQI=","subType":"00"}},"x":"not json"}"#
        );
    }

    #[test]
    fn grid_values_of_every_bson_type_read_back() {
        // What the grid holds for a document, written back as text, is the
        // document's own relaxed Extended JSON.
        let d = doc! {
            "_id": ObjectId::parse_str("65f0a1b2c3d4e5f6a7b8c9d0").unwrap(),
            "f": 2.5, "inf": f64::INFINITY, "s": "q\"", "t": true, "z": null,
            "ts": Timestamp { time: 1, increment: 2 },
            "re": Regex { pattern: "a".try_into().unwrap(), options: "i".try_into().unwrap() },
            "far": DateTime::from_millis(253_402_300_800_000),
            "old": DateTime::from_millis(-1),
            "sub": {"b": 1, "a": [DateTime::from_millis(0)]},
        };
        let keys: Vec<String> = d.keys().cloned().collect();
        let row: Vec<Value> = d.values().map(to_value).collect();
        let expected = relaxed_json(&Bson::Document(d));
        assert_eq!(document_json(&keys, &row), expected);
    }

    /// The columns of a `SELECT` are there before the documents, which may lack them.
    #[test]
    fn known_columns_do_not_depend_on_the_documents() {
        let names = ["b", "a", "z", "_id"].map(String::from);
        let docs = [
            doc! {"_id": 1, "a": "x"},
            doc! {"_id": 2, "a": 1, "b": null, "z": 2.5},
        ];
        let mut shape = Shape::known(&names, &docs);
        let columns = |shape: &Shape| -> Vec<(String, String)> {
            let all = shape.columns().iter();
            all.map(|c| (c.name.clone(), c.type_name.clone())).collect()
        };
        let pair = |(name, of): (&str, &str)| (name.to_string(), of.to_string());
        let want = [
            ("b", "null"),
            ("a", "mixed"),
            ("z", "double"),
            ("_id", "int"),
        ]
        .map(pair);
        assert_eq!(columns(&shape), want);
        assert_eq!(
            shape.row(&docs[0]),
            [
                Value::Null,
                Value::Text("x".into()),
                Value::Null,
                Value::Int(1)
            ]
        );
        // One more, which only the documents know, is missing where it is not there.
        assert_eq!(shape.admit(&doc! {"a": 1, "more": true}).len(), 1);
        assert_eq!(shape.row(&docs[0])[4], Value::Missing);
        let empty = Shape::known(&names, &[]);
        assert!(empty.columns().iter().all(|c| c.type_name == "null"));
        assert_eq!(empty.columns().len(), 4);
    }
}
