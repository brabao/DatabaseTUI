//! SQL in a session: what a statement in SQL becomes for the engine, and what the person is
//! told in the place of an error or of an answer about a text they did not write.

use crate::db::types::Value;
use crate::db::DbError;
use crate::i18n::{tr, trf, Msg};
use crate::mongo::sql::{self, mistake, Note, Nothing, Translation};

/// A `SELECT`, ready to run.
pub(super) struct Select {
    /// The JavaScript for the engine: an expression with the cursor of the `aggregate`.
    pub(super) js: String,
    /// The columns, when the `SELECT` says which ones they are.
    pub(super) columns: Option<Vec<String>>,
    /// The notes for when nothing was found, and for when something was.
    notes: Vec<Note>,
    notes_with_rows: Vec<Note>,
    /// What the columns of its one row give when nothing was found
    /// ([`Translation::nothing`]). `None` when it has rows only for what was found.
    nothing: Option<Vec<(usize, Nothing)>>,
}

/// The `SELECT` that `text` is, or `None` when it is a script, as [`sql::read`] reads it.
pub(super) fn read(text: &str) -> Result<Option<Select>, DbError> {
    let translation = sql::read(text).map_err(|e| DbError::Query {
        message: e.message(),
        position: Some(e.at),
    })?;
    let select = translation.map(|translation| {
        let Translation {
            js,
            columns,
            notes,
            notes_with_rows,
            single_row,
            nothing,
        } = translation;
        Select {
            js: alone(&js),
            columns,
            notes,
            notes_with_rows,
            nothing: single_row.then_some(nothing),
        }
    });
    Ok(select)
}

/// `js`, a translation, where a script cannot change what its names are: a variable called
/// `ObjectId` or `Date` is not seen, and nothing is left after it. Only `db` is the one of the
/// session, which `use` and the scripts change on purpose.
fn alone(js: &str) -> String {
    const NAMES: &str = "ObjectId, ISODate, NumberLong, UUID, Date";
    format!("(({{{NAMES}}}) => {js})(__dbtui.sql)")
}

impl Select {
    /// The lines to log after `rows` rows, of which `first` is the first one: the notes.
    /// The ones about a part that the rows prove right are only for a `SELECT` that found nothing.
    pub(super) fn notes(&self, rows: usize, first: Option<&[Value]>) -> Vec<String> {
        let found_nothing = match (rows, first, &self.nothing) {
            (0, ..) => true,
            // Where no column tells, nothing is said: the row may be a right answer.
            (1, Some(row), Some(nothing)) => {
                !nothing.is_empty() && nothing.iter().all(|&(i, n)| is(row.get(i), n))
            }
            _ => false,
        };
        let notes = match found_nothing {
            true => &self.notes,
            false => &self.notes_with_rows,
        };
        notes.iter().map(Note::message).collect()
    }
}

/// Whether `value` is what `nothing` says.
fn is(value: Option<&Value>, nothing: Nothing) -> bool {
    match (nothing, value) {
        (Nothing::Null, Some(Value::Null)) | (Nothing::Zero, Some(Value::Int(0))) => true,
        (Nothing::Zero, Some(Value::Float(n))) => *n == 0.0,
        (Nothing::Zero, Some(Value::Decimal(n))) => n.parse() == Ok(0.0),
        _ => false,
    }
}

/// The engine's `error` on the text of a `SELECT`. The person did not write that text: the
/// error is ours, and its position says nothing.
pub(super) fn not_run(error: DbError) -> DbError {
    match error {
        DbError::Query { message, .. } => DbError::Query {
            message: trf(Msg::SqlNotRun, &[("error", &message)]),
            position: None,
        },
        other => other,
    }
}

/// The server's codes for a function that takes only texts and got another type: `$concat`,
/// `$strLenCP` and `$trim`, some with another one in the engine that runs a `$group`. Measured on
/// 6.0 and 8.0.
const ONLY_TEXTS: &[i32] = &[16702, 7158201, 34471, 50699, 5156302];

/// The server's `error` on a `SELECT`, with what to write when its `code` says that a function
/// got a number or a date where it takes a text, which other databases accept.
pub(super) fn failed(error: DbError, code: Option<i32>) -> DbError {
    match error {
        DbError::Query { message, position } if code.is_some_and(|c| ONLY_TEXTS.contains(&c)) => {
            DbError::Query {
                message: format!("{message}. {}", tr(Msg::SqlOnlyTexts)),
                position,
            }
        }
        other => other,
    }
}

/// The error of a `SELECT` whose text gave no cursor: a script put something else in `db`.
pub(super) fn not_a_cursor() -> DbError {
    not_run(DbError::Query {
        message: tr(Msg::SqlDbReplaced).to_owned(),
        position: None,
    })
}

/// The engine's `error` on `script`, with what to do when it was meant as SQL: a `SELECT` alone on
/// its line is a name of JavaScript, and other forms of SQL are a syntax that it does not have.
pub(super) fn with_hint(error: DbError, script: &str) -> DbError {
    match error {
        DbError::Query { message, position } => DbError::Query {
            message: hint(&message, script).unwrap_or(message),
            position,
        },
        other => other,
    }
}

/// The engine's `message` on `script` with a hint, or `None` when there is none to give.
fn hint(message: &str, script: &str) -> Option<String> {
    if let Some(rest) = message.strip_prefix("ReferenceError: ") {
        let name = rest.strip_suffix(" is not defined")?;
        return name
            .eq_ignore_ascii_case("select")
            .then(|| format!("{message}. {}", tr(Msg::SqlSelectAlone)));
    }
    if !message.starts_with("SyntaxError: ") {
        return None;
    }
    Some(format!("{message}. {}", mistake(script)?))
}
