//! SQL in a session: what a statement in SQL becomes for the engine, and what the person is
//! told in the place of an error or of an answer about a text they did not write.

use crate::db::types::Value;
use crate::db::DbError;
use crate::i18n::{tr, trf, Msg};
use crate::mongo::split_statements;
use crate::mongo::sql::{
    kind, translate, Kind, Note, Nothing, SqlError, SqlErrorKind, Translation,
};

/// A `SELECT`, ready to run.
pub(super) struct Select {
    /// The JavaScript for the engine: an expression with the cursor of the `aggregate`.
    pub(super) js: String,
    /// The columns, when the `SELECT` says which ones they are.
    pub(super) columns: Option<Vec<String>>,
    notes: Vec<Note>,
    /// What the columns of its one row give when nothing was found
    /// ([`Translation::nothing`]). `None` when it has rows only for what was found.
    nothing: Option<Vec<(usize, Nothing)>>,
}

/// The `SELECT` that `text` is, or `None` when it is a script. `text` is a statement, and may
/// have the comments and the `;` around it that the AI agent sends. Any other statement of SQL
/// is an error, and so is a `SELECT` that cannot be translated, with its position in `text`.
pub(super) fn read(text: &str) -> Result<Option<Select>, DbError> {
    // With more than one statement it is a script, which the engine refuses or not.
    let range = match split_statements(text).as_slice() {
        [one] => one.clone(),
        _ => 0..text.len(),
    };
    let statement = &text[range.clone()];
    let error = |e: SqlError| DbError::Query {
        message: e.message(),
        position: Some(range.start + e.at),
    };
    let translation = match kind(statement) {
        Kind::Script => return Ok(None),
        Kind::Select => translate(statement).map_err(error)?,
        Kind::OtherSql(word) => {
            let what = SqlErrorKind::OtherStatement(word);
            // Only comments come before the word.
            let at = crate::mongo::sql::start_of_code(statement);
            return Err(error(SqlError { what, at }));
        }
    };
    let Translation {
        js,
        columns,
        notes,
        single_row,
        nothing,
    } = translation;
    Ok(Some(Select {
        js: alone(&js),
        columns,
        notes,
        nothing: single_row.then_some(nothing),
    }))
}

/// `js`, a translation, where a script cannot change what its names are: a variable called
/// `ObjectId` or `Date` is not seen, and nothing is left after it. Only `db` is the one of the
/// session, which `use` and the scripts change on purpose.
fn alone(js: &str) -> String {
    const NAMES: &str = "ObjectId, ISODate, NumberLong, UUID, Date";
    format!("(({{{NAMES}}}) => {js})(__dbtui.sql)")
}

impl Select {
    /// The lines to log after `rows` rows, of which `first` is the first one: the notes, when
    /// the `SELECT` found nothing.
    pub(super) fn notes(&self, rows: usize, first: Option<&[Value]>) -> Vec<String> {
        let found_nothing = match (rows, first, &self.nothing) {
            (0, ..) => true,
            // Where no column tells, the note may help and does not say that nothing was found.
            (1, Some(row), Some(nothing)) => nothing.iter().all(|&(i, n)| is(row.get(i), n)),
            _ => false,
        };
        let notes = self.notes.iter().filter(|_| found_nothing);
        notes.map(Note::message).collect()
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

/// The error of a `SELECT` whose text gave no cursor: a script put something else in `db`.
pub(super) fn not_a_cursor() -> DbError {
    not_run(DbError::Query {
        message: tr(Msg::SqlDbReplaced).to_owned(),
        position: None,
    })
}

/// The engine's `error` on a script, with what to do when it does not know the name `select`:
/// a `SELECT` alone on its line is a name of JavaScript.
pub(super) fn with_hint(error: DbError) -> DbError {
    match error {
        DbError::Query { message, position } => {
            let name = message.strip_prefix("ReferenceError: ");
            let name = name.and_then(|rest| rest.strip_suffix(" is not defined"));
            let is_select = name.is_some_and(|name| name.eq_ignore_ascii_case("select"));
            let message = match is_select {
                true => trf(Msg::SqlSelectAlone, &[("error", &message)]),
                false => message,
            };
            DbError::Query { message, position }
        }
        other => other,
    }
}
