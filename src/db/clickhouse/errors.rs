//! The server's errors: `Code: N. DB::Exception: message (ERROR_NAME)
//! (version ...)`, or the `exception` a JSON format carries it in.
//!
//! Pure: no I/O and no text of the app's own; the message is the server's.

use serde_json::Value as Json;

use crate::db::DbError;

/// `X-ClickHouse-Exception-Code` of refused credentials.
pub(super) const AUTHENTICATION_FAILED: u16 = 516;
/// The code of a statement the server cancelled (`QUERY_WAS_CANCELLED`,
/// what `KILL QUERY` ends it with). A `max_execution_time` is `159`,
/// `TIMEOUT_EXCEEDED`: an error like any other.
pub(super) const QUERY_CANCELLED: u16 = 394;

/// What the server says of a request it refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ServerError {
    /// The code the server named: the header's, else the body's.
    pub code: Option<u16>,
    /// The message without `Code`, the version the server ran and the
    /// parser's expectations (the analyzed query is dropped too).
    pub message: String,
    /// The byte offset (0-based) a syntax error named.
    pub position: Option<usize>,
}

impl ServerError {
    /// Reads an error body, with the code the
    /// `X-ClickHouse-Exception-Code` header gave (when it gave one).
    pub fn parse(body: &str, header_code: Option<u16>) -> ServerError {
        let text = body.trim();
        // A JSON format reports the error in its `exception` field.
        let from_json = serde_json::from_str::<Json>(text)
            .ok()
            .and_then(|j| j.get("exception").and_then(Json::as_str).map(str::to_owned));
        let text = from_json.as_deref().unwrap_or(text);
        let code = header_code.or_else(|| {
            text.find("Code: ").and_then(|i| {
                let rest = &text[i + "Code: ".len()..];
                let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
                digits.parse().ok()
            })
        });
        let mut message = match text.find("DB::Exception: ") {
            Some(i) => text[i + "DB::Exception: ".len()..].trim(),
            None => text,
        }
        .to_owned();
        // The parser's expectations and the analyzed query are noise; the
        // name of the error comes after them, so it is kept aside.
        let name = error_name(text);
        for cut in [
            " Expected one of:",
            ": While processing ",
            " While processing ",
            " while processing ",
        ] {
            if let Some(i) = message.find(cut) {
                message.truncate(i);
            }
        }
        // The version the server ran; on older servers, a line of its own.
        if let Some(i) = message.rfind(" (version ") {
            message.truncate(i);
        }
        if let Some(i) = message.find('\n') {
            message.truncate(i);
        }
        let mut message = message.trim().to_owned();
        if let Some(name) = name {
            let named = format!("({name})");
            if !message.contains(&named) {
                message.push(' ');
                message.push_str(&named);
            }
        }
        ServerError {
            code,
            message,
            position: position_in(text),
        }
    }

    /// The error as the app shows it.
    pub fn error(&self) -> DbError {
        match self.code {
            Some(QUERY_CANCELLED) => DbError::Cancelled,
            Some(AUTHENTICATION_FAILED) => DbError::AuthFailed(self.message.clone()),
            _ => DbError::Query {
                message: self.message.clone(),
                position: self.position,
            },
        }
    }
}

/// The byte offset (0-based) a syntax error names: `failed at position N`.
pub(super) fn position_in(text: &str) -> Option<usize> {
    let rest = text.split("failed at position ").nth(1)?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse::<usize>().ok()?.checked_sub(1)
}

/// The name the server gives its error: the last `(UPPER_SNAKE)` of the
/// body (`(UNKNOWN_TABLE)`, `(SYNTAX_ERROR)`…), never `(version …)`.
fn error_name(text: &str) -> Option<&str> {
    let mut found = None;
    let mut rest = text;
    while let Some(i) = rest.find('(') {
        let after = &rest[i + 1..];
        let end = after.find(')').unwrap_or(after.len());
        let inner = &after[..end];
        if !inner.is_empty()
            && inner
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        {
            found = Some(inner);
        }
        rest = &after[end.min(after.len())..];
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The body a 23.8 server sends for an unknown table.
    const UNKNOWN_TABLE: &str = "Code: 60. DB::Exception: Table default.nothing does not \
        exist. (UNKNOWN_TABLE) (version 23.8.9.54 (official build))\n";

    #[test]
    fn the_message_is_the_servers_without_code_or_version() {
        let e = ServerError::parse(UNKNOWN_TABLE, Some(60));
        assert_eq!(
            e,
            ServerError {
                code: Some(60),
                message: "Table default.nothing does not exist. (UNKNOWN_TABLE)".into(),
                position: None,
            }
        );
        assert_eq!(
            e.error(),
            DbError::Query {
                message: "Table default.nothing does not exist. (UNKNOWN_TABLE)".into(),
                position: None,
            }
        );
    }

    #[test]
    fn the_code_comes_from_the_header_else_the_body() {
        assert_eq!(ServerError::parse(UNKNOWN_TABLE, None).code, Some(60));
        assert_eq!(
            ServerError::parse("not a server", Some(516)).code,
            Some(516)
        );
        assert_eq!(ServerError::parse("not a server", None).code, None);
    }

    #[test]
    fn a_json_format_carries_the_same_error() {
        let body = r#"{
	"meta":
	[

	],

	"data":
	[

	],

	"rows": 0,

	"exception": "Code: 60. DB::Exception: Table default.t does not exist. (UNKNOWN_TABLE) (version 24.9.2.42 (official build))\n"
}"#;
        let e = ServerError::parse(body, Some(60));
        assert_eq!(e.message, "Table default.t does not exist. (UNKNOWN_TABLE)");
    }

    #[test]
    fn a_syntax_error_keeps_its_position_and_drops_the_expectations() {
        let body = "Code: 62. DB::Exception: Syntax error: failed at position 7 ('FRM'): \
            SELECT 1 FRM t. Expected one of: token, Dot, Equals, end of query. (SYNTAX_ERROR) \
            (version 23.8.9.54 (official build))";
        let e = ServerError::parse(body, Some(62));
        assert_eq!(e.position, Some(6));
        assert_eq!(
            e.message,
            "Syntax error: failed at position 7 ('FRM'): SELECT 1 FRM t. (SYNTAX_ERROR)"
        );
        assert_eq!(
            e.error(),
            DbError::Query {
                message: e.message.clone(),
                position: Some(6),
            }
        );
    }

    #[test]
    fn the_analyzed_query_is_dropped_and_hints_kept() {
        let body = "Code: 46. DB::Exception: Unknown function lowCardinality. Maybe you \
            meant: ['toLowCardinality','lowCardinalityKeys']: While processing number, \
            toString(number) AS s. (UNKNOWN_FUNCTION) (version 23.8.9.54 (official build))";
        let e = ServerError::parse(body, None);
        assert_eq!(
            e.message,
            "Unknown function lowCardinality. Maybe you meant: \
             ['toLowCardinality','lowCardinalityKeys'] (UNKNOWN_FUNCTION)"
        );
    }

    #[test]
    fn authentication_and_cancellation_have_their_own_errors() {
        let auth = ServerError::parse(
            "Code: 516. DB::Exception: api_asia: Authentication failed: password is \
             incorrect. (AUTHENTICATION_FAILED) (version 23.8.9.54 (official build))",
            Some(516),
        );
        assert_eq!(
            auth.error(),
            DbError::AuthFailed(
                "api_asia: Authentication failed: password is incorrect. (AUTHENTICATION_FAILED)"
                    .into()
            )
        );
        // What a 23.8 server answers the request of a killed query.
        let killed = ServerError::parse(
            "Code: 394. DB::Exception: Query was cancelled. (QUERY_WAS_CANCELLED) \
             (version 23.8.9.54 (official build))\n",
            Some(394),
        );
        assert_eq!(killed.code, Some(394));
        assert_eq!(killed.error(), DbError::Cancelled);
        // The same from a 24.9 server, in the request's JSON format, with
        // the code read from the body.
        let killed = ServerError::parse(
            "{\n\t\"meta\":\n\t[\n\t\t{\n\t\t\t\"name\": \"sleep(2)\",\n\t\t\t\"type\": \"UInt8\"\n\t\t}\n\t],\n\n\t\"data\":\n\t[\n\n\t],\n\n\t\"rows\": 0,\n\n\t\"exception\": \"Code: 394. DB::Exception: Query was cancelled. (QUERY_WAS_CANCELLED) (version 24.9.2.42 (official build))\"\n}\n",
            None,
        );
        assert_eq!(killed.code, Some(394));
        assert_eq!(killed.error(), DbError::Cancelled);
        // A query a `max_execution_time` ended is an error, not a cancel.
        let slow = ServerError::parse(
            "Code: 159. DB::Exception: Timeout exceeded: elapsed 1.003 seconds, maximum: 1. \
             (TIMEOUT_EXCEEDED) (version 23.8.9.54 (official build))",
            Some(159),
        );
        assert_eq!(
            slow.error(),
            DbError::Query {
                message: "Timeout exceeded: elapsed 1.003 seconds, maximum: 1. (TIMEOUT_EXCEEDED)"
                    .into(),
                position: None,
            }
        );
    }

    #[test]
    fn older_servers_name_the_version_on_its_own_line() {
        let body = "Code: 60.\nDB::Exception: Table default.t doesn't exist. \
            (NO_SUCH_TABLE)\n(0.0.12)\n";
        let e = ServerError::parse(body, None);
        assert_eq!(e.code, Some(60));
        assert_eq!(e.message, "Table default.t doesn't exist. (NO_SUCH_TABLE)");
    }

    #[test]
    fn positions_are_byte_offsets_from_one() {
        assert_eq!(position_in("failed at position 1 ('SELCT')"), Some(0));
        assert_eq!(position_in("failed at position 17 (SELECT)"), Some(16));
        assert_eq!(position_in("nothing"), None);
        assert_eq!(position_in("failed at position 0"), None);
    }
}
