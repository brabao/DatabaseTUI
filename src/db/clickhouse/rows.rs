//! Reading a `JSONCompact` answer: its `meta` block (every column's name
//! and ClickHouse type), then one line per row; and its cells as
//! [`Value`]s, by their column's type.
//!
//! The format is what the driver asks for with
//! `output_format_json_quote_64bit_integers = 0`: every number is a JSON
//! number, strings are quoted, `NULL` is `null`, and arrays, tuples and
//! maps are JSON containers. Infinities and NaN are the exception: the
//! server writes `inf`, `-inf` and `nan` bare, which is not JSON, so a row
//! that does not parse gets those quoted and is read again.

use std::pin::Pin;

use futures_util::{Stream, StreamExt as _};
use reqwest::Response;
use serde::Deserialize;
use serde_json::Value as Json;

use super::super::DbError;
use crate::db::types::Value;

/// A column of the `meta` block.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub(super) struct MetaColumn {
    /// The column's name or alias.
    pub name: String,
    /// Its ClickHouse type, as the server spells it.
    #[serde(rename = "type")]
    pub r#type: String,
}

/// A `JSONCompact` answer being read: a line at a time off the answer's
/// bytes.
pub(super) struct Rows {
    stream: Pin<Box<dyn Stream<Item = Result<Vec<u8>, reqwest::Error>> + Send>>,
    /// The bytes read and not yet split into lines.
    buf: Vec<u8>,
    /// Whether the answer ended.
    eof: bool,
    stage: Stage,
}

/// Where the reading is in the document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Before `"data":` (the `meta` block, unless it was read).
    Head,
    /// After `"data":`, before its `[`.
    Data,
    /// In the rows.
    Rows,
    /// After the rows: the rest (`rows`, `statistics`…) is not read.
    Done,
}

impl Rows {
    pub(super) fn new(resp: Response) -> Rows {
        Rows {
            stream: Box::pin(resp.bytes_stream().map(|r| r.map(|b| b.to_vec()))),
            buf: Vec::new(),
            eof: false,
            stage: Stage::Head,
        }
    }

    /// The next line of the answer (without its end of line); `None` at
    /// its end. A lost answer fails the statement.
    pub(super) async fn line(&mut self) -> Result<Option<String>, DbError> {
        loop {
            if let Some(i) = self.buf.iter().position(|&b| b == b'\n') {
                let mut line: Vec<u8> = self.buf.drain(..=i).collect();
                // The `\n` drained with the line, then a `\r` before it.
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(Some(String::from_utf8_lossy(&line).into_owned()));
            }
            if self.eof {
                return Ok(if self.buf.is_empty() {
                    None
                } else {
                    Some(String::from_utf8_lossy(&std::mem::take(&mut self.buf)).into_owned())
                });
            }
            match self.stream.as_mut().next().await {
                Some(Ok(bytes)) => self.buf.extend_from_slice(&bytes),
                Some(Err(e)) => return Err(DbError::ConnectionLost(e.to_string())),
                None => self.eof = true,
            }
        }
    }

    /// Reads the `meta` block: every column, in order. An answer without
    /// rows (an `INSERT`, a `CREATE`) still names no column.
    pub(super) async fn meta(&mut self) -> Result<Vec<MetaColumn>, DbError> {
        if self.stage != Stage::Head {
            return Ok(Vec::new());
        }
        loop {
            match self.line().await? {
                None => return Ok(Vec::new()),
                Some(l) if l.trim() == "\"meta\":" => break,
                Some(l) if l.trim() == "\"data\":" => {
                    // No meta block: nothing to read (and no rows to skip).
                    self.stage = Stage::Data;
                    return Ok(Vec::new());
                }
                Some(_) => {}
            }
        }
        // The block: `[`, the entries (each on lines of its own), `],`.
        let mut text = String::from("[");
        let mut started = false;
        let read = async {
            loop {
                let Some(l) = self.line().await? else {
                    break;
                };
                let t = l.trim();
                if !started {
                    started = t == "[";
                    continue;
                }
                if t == "]," {
                    break;
                }
                text.push_str(&l);
                text.push('\n');
            }
            Ok::<(), DbError>(())
        };
        read.await?;
        text.push(']');
        serde_json::from_str::<Vec<MetaColumn>>(&text).map_err(|e| DbError::Query {
            message: format!("unreadable column list from the server: {e}"),
            position: None,
        })
    }

    /// The next row, as the JSON of each cell; `None` after the last. The
    /// rows of an answer whose `meta` was not read come all the same.
    pub(super) async fn next(&mut self) -> Result<Option<Vec<Json>>, DbError> {
        loop {
            if self.stage == Stage::Done {
                return Ok(None);
            }
            let Some(l) = self.line().await? else {
                self.stage = Stage::Done;
                return Ok(None);
            };
            let t = l.trim();
            match self.stage {
                Stage::Head => {
                    if t == "\"data\":" {
                        self.stage = Stage::Data;
                    }
                }
                Stage::Data => match t {
                    "[" => self.stage = Stage::Rows,
                    _ if t.starts_with(']') => {
                        self.stage = Stage::Done;
                        return Ok(None);
                    }
                    _ => {}
                },
                Stage::Rows => {
                    if t.starts_with('[') {
                        return parse_row(&l).map(Some);
                    }
                    if t.starts_with(']') {
                        self.stage = Stage::Done;
                        return Ok(None);
                    }
                }
                Stage::Done => {}
            }
        }
    }
}

/// One row's line (`\t\t[1,"a"],`): its cells' JSON.
fn parse_row(line: &str) -> Result<Vec<Json>, DbError> {
    let text = line.trim().trim_end_matches(',');
    let unreadable = |e: String| DbError::Query {
        message: format!("unreadable row from the server: {e}"),
        position: None,
    };
    match serde_json::from_str::<Vec<Json>>(text) {
        Ok(row) => Ok(row),
        Err(first) => serde_json::from_str::<Vec<Json>>(&quote_bare_words(text))
            .map_err(|_| unreadable(first.to_string())),
    }
}

/// The bare words the server writes for what JSON has no number for.
const BARE_WORDS: [&str; 5] = ["inf", "+inf", "-inf", "nan", "NaN"];

/// `text` with its bare `inf`, `-inf`, `nan` (and so on) quoted: outside
/// strings, a word that is not `true`, `false`, `null` or a number.
pub(super) fn quote_bare_words(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            if c == '\\' {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else if c == '"' {
                in_string = false;
            }
        } else if c == '"' {
            in_string = true;
            out.push(c);
        } else if c.is_ascii_alphabetic() || c == '-' || c == '+' {
            let mut word = String::new();
            word.push(c);
            while chars.peek().is_some_and(|n| n.is_ascii_alphanumeric()) {
                word.push(chars.next().unwrap_or_default());
            }
            if BARE_WORDS.contains(&word.as_str()) {
                out.push('"');
                out.push_str(&word);
                out.push('"');
            } else {
                out.push_str(&word);
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// The cells of a row, by their column's type. A cell without a column
/// (or with a type the driver does not know) is kept as it came.
pub(super) fn row_values(row: Vec<Json>, columns: &[MetaColumn]) -> Vec<Value> {
    row.into_iter()
        .enumerate()
        .map(|(i, v)| match columns.get(i) {
            Some(c) => value(v, &c.r#type),
            None => value(v, ""),
        })
        .collect()
}

/// A cell of ClickHouse type `ty` as the app shows it.
pub(super) fn value(v: Json, ty: &str) -> Value {
    if v.is_null() {
        return Value::Null;
    }
    let (head, args) = split_type(ty);
    let lower = head.to_ascii_lowercase();
    match lower.as_str() {
        // The type inside is what the value is.
        "nullable" | "lowcardinality" => value(v, args),
        "bool" => match (v.as_bool(), v.as_i64()) {
            (Some(b), _) => Value::Bool(b),
            (None, Some(i)) => Value::Int(i),
            (None, None) => exact(v),
        },
        "int8" | "int16" | "int32" | "int64" | "uint8" | "uint16" | "uint32" => match v.as_i64() {
            Some(i) => Value::Int(i),
            None => exact(v),
        },
        // Too large for an `Int` (18446744073709551615), or quoted.
        "uint64" | "int128" | "uint128" | "int256" | "uint256" => match v.as_i64() {
            Some(i) => Value::Int(i),
            None => exact(v),
        },
        "float32" | "float64" => match v.as_f64() {
            Some(f) => Value::Float(f),
            // `inf`, `nan`: text keeps them exact.
            None => exact(v),
        },
        "decimal" | "decimal32" | "decimal64" | "decimal128" | "decimal256" => {
            Value::Decimal(v.to_string())
        }
        "date" => Value::Date(text_of(v)),
        "date32" => Value::Date(text_of(v)),
        "datetime" | "datetime64" => Value::Timestamp(text_of(v)),
        "time" | "time64" => Value::Time(text_of(v)),
        "uuid" => Value::Uuid(text_of(v)),
        // Labels, addresses and strings of fixed width are text.
        "enum" | "enum8" | "enum16" | "ipv4" | "ipv6" | "string" | "fixedstring" => other(v),
        // Containers and the types without one shape: as JSON, compact.
        _ => match &v {
            Json::Array(_) | Json::Object(_) => serde_json::to_string(&v)
                .map(Value::Json)
                .unwrap_or_else(|_| Value::Other(v.to_string())),
            _ => other(v),
        },
    }
}

/// A value as text, whatever JSON kind it has.
fn text_of(v: Json) -> String {
    other(v).display().into_owned()
}

/// What a column of a kind gives that is not of it: the value as it came
/// ([`Value::Other`]), so it is neither shown as a string nor lost.
fn exact(v: Json) -> Value {
    Value::Other(text_of(v))
}

/// A value as it came when its type says nothing more.
fn other(v: Json) -> Value {
    match v {
        Json::String(s) => Value::Text(s),
        Json::Bool(b) => Value::Bool(b),
        // An integer as far as an `Int` holds, a float as a `Float`.
        Json::Number(n) if n.is_f64() => n
            .as_f64()
            .map_or_else(|| Value::Other(n.to_string()), Value::Float),
        Json::Number(n) => n
            .as_i64()
            .map_or_else(|| Value::Other(n.to_string()), Value::Int),
        // A container, as the server wrote it.
        other => Value::Other(other.to_string()),
    }
}

/// A type without its parameters: `Decimal(18, 2)` is (`Decimal`, `18,
/// 2`), `Array(Nullable(UInt8))` (`Array`, `Nullable(UInt8)`); a type
/// without parentheses has no parameters. Both are trimmed.
fn split_type(ty: &str) -> (&str, &str) {
    let ty = ty.trim();
    match ty.find('(') {
        Some(i) => {
            let inner = ty[i + 1..].strip_suffix(')').unwrap_or(&ty[i + 1..]);
            (ty[..i].trim(), inner.trim())
        }
        None => (ty, ""),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn numbers_strings_and_containers_follow_their_type() {
        use Value::*;
        assert_eq!(value(json!(1), "UInt8"), Int(1));
        assert_eq!(
            value(json!(-9223372036854775808i64), "Int64"),
            Int(i64::MIN)
        );
        assert_eq!(
            value(json!(18446744073709551615u64), "UInt64"),
            Other("18446744073709551615".into())
        );
        assert_eq!(
            value(json!("18446744073709551615"), "UInt64"),
            Other("18446744073709551615".into())
        );
        assert_eq!(value(json!(1.5), "Float64"), Float(1.5));
        assert_eq!(value(json!("inf"), "Float64"), Other("inf".into()));
        assert_eq!(value(json!(1.25), "Decimal(18, 2)"), Decimal("1.25".into()));
        assert_eq!(
            value(json!(-7.5), "Decimal32(9, 1)"),
            Decimal("-7.5".into())
        );
        assert_eq!(value(json!(true), "Bool"), Bool(true));
        assert_eq!(value(json!(1), "Bool"), Int(1));
        assert_eq!(
            value(json!("2026-01-02"), "Date"),
            Date("2026-01-02".into())
        );
        assert_eq!(
            value(json!("2026-01-02"), "Date32"),
            Date("2026-01-02".into())
        );
        assert_eq!(
            value(json!("2026-01-02 03:04:05"), "DateTime"),
            Timestamp("2026-01-02 03:04:05".into())
        );
        assert_eq!(
            value(json!("2026-01-02 03:04:05.123"), "DateTime64(3)"),
            Timestamp("2026-01-02 03:04:05.123".into())
        );
        assert_eq!(value(json!("abc"), "UUID"), Uuid("abc".into()));
        assert_eq!(value(json!("1.2.3.4"), "IPv4"), Text("1.2.3.4".into()));
        assert_eq!(value(json!("::1"), "IPv6"), Text("::1".into()));
        assert_eq!(value(json!("x"), "Enum8('x' = 1)"), Text("x".into()));
        assert_eq!(
            value(json!("ab\u{0}"), "FixedString(3)"),
            Text("ab\u{0}".into())
        );
        assert_eq!(
            value(json!("lc"), "LowCardinality(String)"),
            Text("lc".into())
        );
        assert_eq!(
            value(json!("it's \"q\" \\"), "String"),
            Text("it's \"q\" \\".into())
        );
        assert_eq!(value(json!([1, 2]), "Array(UInt8)"), Json("[1,2]".into()));
        assert_eq!(
            value(json!([1, "a"]), "Tuple(UInt8, String)"),
            Json("[1,\"a\"]".into())
        );
        assert_eq!(
            value(json!({"k": 1}), "Map(String, UInt8)"),
            Json("{\"k\":1}".into())
        );
        assert_eq!(value(json!(null), "Nullable(UInt8)"), Null);
        assert_eq!(value(json!(null), "Nullable(Nothing)"), Null);
        assert_eq!(value(json!(7), "Nullable(UInt8)"), Int(7));
        assert_eq!(
            value(json!([null, 1]), "Array(Nullable(UInt8))"),
            Json("[null,1]".into())
        );
        // A type the driver does not know: the value as it came.
        assert_eq!(
            value(json!("v"), "Variant(String, UInt8)"),
            Text("v".into())
        );
        assert_eq!(value(json!(3), ""), Int(3));
    }

    #[test]
    fn types_split_into_head_and_parameters() {
        assert_eq!(split_type("UInt8"), ("UInt8", ""));
        assert_eq!(split_type(" Nullable(String) "), ("Nullable", "String"));
        assert_eq!(split_type("Decimal(18, 2)"), ("Decimal", "18, 2"));
        assert_eq!(
            split_type("Array(Nullable(UInt8))"),
            ("Array", "Nullable(UInt8)")
        );
        assert_eq!(split_type("Broken("), ("Broken", ""));
    }

    #[test]
    fn bare_infinities_get_quoted_outside_strings() {
        assert_eq!(
            quote_bare_words(r#"[1,inf,-inf,nan,"inf", "a\"nan", NaN]"#),
            r#"[1,"inf","-inf","nan","inf", "a\"nan", "NaN"]"#
        );
        assert_eq!(
            quote_bare_words(r#"[+inf, infinity, information]"#),
            r#"["+inf", infinity, information]"#
        );
        // What parses already is left as it is.
        assert_eq!(
            quote_bare_words(r#"[1,"a",true,false,null,-2.5e3]"#),
            r#"[1,"a",true,false,null,-2.5e3]"#
        );
    }

    #[test]
    fn a_row_with_bare_infinities_reads() {
        assert_eq!(
            parse_row(r#"		[1,inf,"nan",nan],"#).unwrap(),
            vec![json!(1), json!("inf"), json!("nan"), json!("nan")]
        );
        assert_eq!(parse_row("[1, 2]").unwrap(), vec![json!(1), json!(2)]);
        assert!(parse_row(r#"[1,"open""#).is_err());
    }

    #[test]
    fn a_row_becomes_values_by_its_columns() {
        let columns: Vec<MetaColumn> = serde_json::from_str(
            r#"[{"name": "a", "type": "UInt8"}, {"name": "b", "type": "String"}]"#,
        )
        .unwrap();
        assert_eq!(
            row_values(vec![json!(1), json!("x")], &columns),
            vec![Value::Int(1), Value::Text("x".into())]
        );
        // More cells than columns: kept as they came.
        assert_eq!(
            row_values(vec![json!(1), json!("x"), json!(true)], &columns),
            vec![Value::Int(1), Value::Text("x".into()), Value::Bool(true)]
        );
    }
}
