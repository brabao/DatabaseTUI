//! What the network drivers (PostgreSQL, MySQL/MariaDB) share: text values
//! into [`Value`], the password filter for messages, connection-loss
//! detection and short side connections (used to cancel statements).

use std::future::Future;
use std::time::Duration;

use super::types::Value;
use super::{ConnectTarget, DbError};
use crate::secrets::Secret;
use crate::sql::{tokenize, Dialect, TokenKind};

/// How long a side connection may take to connect and run its action.
pub const SIDE_TIMEOUT: Duration = Duration::from_secs(5);

/// What a column's text holds, decided by the driver from the column type;
/// [`text_value`] converts the text accordingly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextType {
    /// Signed integer.
    Int,
    /// Unsigned integer.
    UInt,
    /// Floating point.
    Float,
    /// Exact decimal.
    Decimal,
    /// Boolean.
    Bool,
    /// Binary data.
    Bytes,
    /// JSON document.
    Json,
    /// UUID.
    Uuid,
    /// Date.
    Date,
    /// Time of day.
    Time,
    /// Timestamp.
    Timestamp,
    /// Character data.
    Text,
    /// Anything else (arrays, geometry, enums, ...).
    Other,
}

/// Converts the server's text for a value of type `kind` (design §6.1).
///
/// Integers become [`Value::Int`], or [`Value::Decimal`] when they do not
/// fit an `i64`; floats [`Value::Float`] (`NaN` and the infinities
/// included); [`TextType::Bytes`] takes PostgreSQL's `\x` hex form and
/// keeps any other text as its raw bytes (MySQL sends binary data as is);
/// dates, times, JSON and UUIDs keep the server's text. Text that does not
/// convert becomes [`Value::Other`] with the original text, never an error.
pub fn text_value(kind: TextType, s: &str) -> Value {
    let other = || Value::Other(s.to_string());
    match kind {
        TextType::Int | TextType::UInt => match s.parse::<i64>() {
            Ok(i) => Value::Int(i),
            Err(_) if is_decimal(s, false) => Value::Decimal(s.to_string()),
            Err(_) => other(),
        },
        TextType::Float => s.parse::<f64>().map_or_else(|_| other(), Value::Float),
        TextType::Decimal if is_decimal(s, true) => Value::Decimal(s.to_string()),
        TextType::Decimal => other(),
        TextType::Bool => match s {
            "t" | "true" | "1" => Value::Bool(true),
            "f" | "false" | "0" => Value::Bool(false),
            _ => other(),
        },
        TextType::Bytes => Value::Bytes(
            s.strip_prefix("\\x")
                .and_then(hex)
                .unwrap_or_else(|| s.as_bytes().to_vec()),
        ),
        TextType::Json => Value::Json(s.to_string()),
        TextType::Uuid => Value::Uuid(s.to_string()),
        TextType::Date => Value::Date(s.to_string()),
        TextType::Time => Value::Time(s.to_string()),
        TextType::Timestamp => Value::Timestamp(s.to_string()),
        TextType::Text => Value::Text(s.to_string()),
        TextType::Other => other(),
    }
}

/// Whether `s` is a plain decimal number: an optional sign and digits,
/// with one `.` among them when `fraction` allows it.
fn is_decimal(s: &str, fraction: bool) -> bool {
    let digits = s.strip_prefix(['-', '+']).unwrap_or(s);
    let (int, frac) = match digits.split_once('.') {
        Some((i, f)) if fraction => (i, f),
        Some(_) => return false,
        None => (digits, ""),
    };
    let all_digits = |p: &str| p.bytes().all(|b| b.is_ascii_digit());
    !(int.is_empty() && frac.is_empty()) && all_digits(int) && all_digits(frac)
}

/// Decodes hex digits (an even number of them); `None` otherwise.
fn hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let digit = |b: u8| (b as char).to_digit(16);
    s.as_bytes()
        .chunks(2)
        .map(|p| Some((digit(p[0])? * 16 + digit(p[1])?) as u8))
        .collect()
}

/// The upper-cased keywords and identifiers of `sql` in `dialect`, in
/// order (strings, quoted identifiers and comments left out).
pub fn words(sql: &str, dialect: Dialect) -> Vec<String> {
    tokenize(sql, dialect)
        .into_iter()
        .filter(|t| matches!(t.kind, TokenKind::Keyword | TokenKind::Identifier))
        .map(|t| sql[t.start..t.end].to_ascii_uppercase())
        .collect()
}

/// `msg` with every occurrence of the password replaced by `***`, for
/// messages a server may echo the password in.
pub fn redact(msg: &str, secret: Option<&Secret>) -> String {
    match secret.map(Secret::expose) {
        Some(pw) if !pw.is_empty() => msg.replace(pw, "***"),
        _ => msg.to_string(),
    }
}

/// Whether `e` means the connection is gone.
///
/// I/O, TLS and protocol errors, a closed pool or a crashed worker, and
/// the server errors that end the session: SQLSTATE class `08`
/// (connection exception) and PostgreSQL's `57P01` (terminated by an
/// administrator), `57P02` (crash shutdown) and `57P03` (cannot connect
/// now).
pub fn is_connection_lost(e: &sqlx::Error) -> bool {
    match e {
        sqlx::Error::Io(_)
        | sqlx::Error::Tls(_)
        | sqlx::Error::Protocol(_)
        | sqlx::Error::PoolClosed
        | sqlx::Error::WorkerCrashed => true,
        sqlx::Error::Database(db) => db.code().is_some_and(|c| {
            c.starts_with("08") || matches!(c.as_ref(), "57P01" | "57P02" | "57P03")
        }),
        _ => false,
    }
}

/// A connection a driver can open from a [`ConnectTarget`] for
/// [`with_side_connection`].
pub trait SideConnect: Sized + Send {
    /// Opens a connection to `target`.
    fn open(target: &ConnectTarget) -> impl Future<Output = Result<Self, DbError>> + Send;
}

/// Opens a new connection of type `C` to `target` (same host, user,
/// password and TLS as the session) and runs `f` on it, which takes the
/// connection and closes it. Connecting and running together are bounded
/// by [`SIDE_TIMEOUT`] ([`DbError::Timeout`]); see [`on_side_connection`]
/// for the errors.
pub async fn with_side_connection<C, F, Fut>(target: &ConnectTarget, f: F) -> Result<(), DbError>
where
    C: SideConnect,
    F: FnOnce(C) -> Fut,
    Fut: Future<Output = Result<(), sqlx::Error>>,
{
    tokio::time::timeout(SIDE_TIMEOUT, on_side_connection(target, f))
        .await
        .unwrap_or(Err(DbError::Timeout))
}

/// [`with_side_connection`] without a time limit of its own, for callers
/// that bound it themselves: a cancel request, which the worker waits for
/// up to its `CANCEL_TIMEOUT` before closing the session, so a shorter
/// limit here would only turn a slow cancel into a failed one. Connecting
/// fails as `C` reports it; a failure of `f` comes back as
/// [`DbError::Query`], with the password filtered out.
pub async fn on_side_connection<C, F, Fut>(target: &ConnectTarget, f: F) -> Result<(), DbError>
where
    C: SideConnect,
    F: FnOnce(C) -> Fut,
    Fut: Future<Output = Result<(), sqlx::Error>>,
{
    let conn = C::open(target).await?;
    f(conn).await.map_err(|e| DbError::Query {
        message: redact(&e.to_string(), target.password.as_ref()),
        position: None,
    })
}

/// A failed cancel request (on the side connection) as
/// [`DbError::CancelFailed`]. It keeps the server's or driver's own message
/// rather than the error's English `Display`, since the UI words the rest;
/// an error without one gives its localized text.
pub fn cancel_failed(e: DbError) -> DbError {
    let why = match e {
        DbError::Connect(m)
        | DbError::AuthFailed(m)
        | DbError::ConnectionLost(m)
        | DbError::CancelFailed(m) => m,
        DbError::Query { message, .. } => message,
        other => other.localized(),
    };
    DbError::CancelFailed(why)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_failed_keeps_the_inner_message() {
        crate::i18n::init(crate::i18n::Locale::PtBr);
        let cases = [
            (DbError::Connect("refused".into()), "refused".to_string()),
            (
                DbError::AuthFailed("bad password".into()),
                "bad password".into(),
            ),
            (DbError::ConnectionLost("eof".into()), "eof".into()),
            (
                DbError::Query {
                    message: "permission denied".into(),
                    position: None,
                },
                "permission denied".into(),
            ),
            (
                DbError::Timeout,
                crate::i18n::tr(crate::i18n::Msg::ConnectTimeout).to_string(),
            ),
        ];
        for (e, why) in cases {
            assert_eq!(cancel_failed(e), DbError::CancelFailed(why));
        }
    }

    #[test]
    fn text_value_table() {
        use TextType as T;
        let cases = [
            (T::Int, "42", Value::Int(42)),
            (
                T::Int,
                "99999999999999999999",
                Value::Decimal("99999999999999999999".into()),
            ),
            (T::Int, "-7", Value::Int(-7)),
            (
                T::UInt,
                "18446744073709551615",
                Value::Decimal("18446744073709551615".into()),
            ),
            (T::UInt, "5", Value::Int(5)),
            (T::Float, "1.5", Value::Float(1.5)),
            (T::Float, "-Infinity", Value::Float(f64::NEG_INFINITY)),
            (T::Decimal, "12.30", Value::Decimal("12.30".into())),
            (T::Decimal, "-0.5", Value::Decimal("-0.5".into())),
            (T::Decimal, "NaN", Value::Other("NaN".into())),
            (T::Bool, "t", Value::Bool(true)),
            (T::Bool, "f", Value::Bool(false)),
            (T::Bool, "1", Value::Bool(true)),
            (T::Bool, "maybe", Value::Other("maybe".into())),
            (T::Bytes, "\\x00ff", Value::Bytes(vec![0, 255])),
            (T::Bytes, "\\x", Value::Bytes(vec![])),
            // Not hex: the raw bytes (MySQL sends them as they are).
            (T::Bytes, "ab", Value::Bytes(b"ab".to_vec())),
            (T::Json, "{\"a\": 1}", Value::Json("{\"a\": 1}".into())),
            (T::Uuid, "a0ee", Value::Uuid("a0ee".into())),
            (T::Date, "infinity", Value::Date("infinity".into())),
            (T::Time, "10:00:00", Value::Time("10:00:00".into())),
            (
                T::Timestamp,
                "2024-01-02",
                Value::Timestamp("2024-01-02".into()),
            ),
            (T::Text, "ação", Value::Text("ação".into())),
            (T::Other, "{1,2}", Value::Other("{1,2}".into())),
            (T::Int, "abc", Value::Other("abc".into())),
            (T::Int, "", Value::Other("".into())),
            (T::Float, "x", Value::Other("x".into())),
        ];
        for (kind, text, want) in cases {
            assert_eq!(text_value(kind, text), want, "{kind:?} {text:?}");
        }
        match text_value(T::Float, "NaN") {
            Value::Float(f) => assert!(f.is_nan()),
            other => panic!("NaN gave {other:?}"),
        }
    }

    #[test]
    fn words_skip_strings_and_comments() {
        assert_eq!(
            words(
                "delete /* returning */ from t where a = 'returning' returning id",
                Dialect::Postgres
            ),
            ["DELETE", "FROM", "T", "WHERE", "A", "RETURNING", "ID"]
        );
        assert_eq!(words("desc `t`", Dialect::Mysql), ["DESC"]);
    }

    #[test]
    fn redact_removes_secret() {
        let s = Secret::new("p@ss:w/ord ção\"'\\".into());
        let out = redact("bad p@ss:w/ord ção\"'\\ here", Some(&s));
        assert!(!out.contains("p@ss:w/ord ção\"'\\"), "{out}");
        assert_eq!(out, "bad *** here");
        assert_eq!(redact("plain", None), "plain");
        // An empty password redacts nothing.
        assert_eq!(redact("plain", Some(&Secret::new(String::new()))), "plain");
    }

    #[test]
    fn connection_lost_errors() {
        use std::io;
        assert!(is_connection_lost(&sqlx::Error::Io(io::Error::from(
            io::ErrorKind::ConnectionReset
        ))));
        assert!(is_connection_lost(&sqlx::Error::PoolClosed));
        assert!(is_connection_lost(&sqlx::Error::Protocol("eof".into())));
        assert!(!is_connection_lost(&sqlx::Error::RowNotFound));
    }
}
