//! What a name of a `SELECT` is: a field of the document, or a column.

use super::ast::{Name, Source, Span};
use super::error::{part, SqlError, SqlErrorKind};
use super::js::Js;

/// The names that a part of a `SELECT` may use.
#[derive(Clone)]
pub(crate) struct Names<'t> {
    statement: &'t str,
    source: &'t Source,
    /// The columns, which only an `ORDER BY` knows. One goes before a field of
    /// the same name.
    columns: Vec<(Name, Place)>,
    /// The number of the next variable.
    next: std::cell::Cell<usize>,
}

/// Where the value of a name is.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Place {
    /// This path of the document.
    Field(Vec<Name>),
    /// This path inside the variable of this number.
    Variable(usize, Vec<Name>),
}

impl Place {
    /// Whether `path`, which starts with the name of a column that is here, is
    /// inside it: the column alone, or a part of another field of the document.
    /// With the name of the column in both, it is the document that has the part.
    pub(super) fn leads(&self, path: &[Name]) -> bool {
        let is_other = |to: &Vec<Name>| to.first() != path.first();
        path.len() == 1 || matches!(self, Place::Field(to) if is_other(to))
    }

    /// The place of `path` inside this one.
    fn inside(mut self, path: &[Name]) -> Place {
        match &mut self {
            Place::Field(to) | Place::Variable(_, to) => to.extend_from_slice(path),
        }
        self
    }
}

/// The variable of number `n`.
pub(super) fn variable(n: usize, path: Vec<Name>) -> Js {
    Js::InternalVar("v", n, path)
}

impl<'t> Names<'t> {
    /// The names of a `SELECT`, the text `statement`, that reads only `source`.
    pub(crate) fn new(statement: &'t str, source: &'t Source) -> Names<'t> {
        Names {
            statement,
            source,
            columns: Vec::new(),
            next: std::cell::Cell::new(0),
        }
    }

    /// The same names, and `columns`.
    pub(crate) fn with_columns(&self, columns: Vec<(Name, Place)>) -> Names<'t> {
        Names {
            columns,
            ..self.clone()
        }
    }

    /// What the person wrote at `span`.
    pub(crate) fn text(&self, span: Span) -> &'t str {
        &self.statement[span.start..span.end]
    }

    /// The refusal of what is at `span`.
    pub(super) fn refusal(&self, what: fn(String) -> SqlErrorKind, span: Span) -> SqlError {
        SqlError {
            what: what(part(self.text(span))),
            at: span.start,
        }
    }

    /// The number of a variable that no other expression around has.
    pub(crate) fn new_variable(&self) -> usize {
        self.next.replace(self.next.get() + 1)
    }

    /// Whether `path` starts with what qualifies the fields of the collection.
    /// One name alone is a field, also when it is the name of the collection.
    pub(crate) fn is_qualified(&self, path: &[Name]) -> bool {
        path.len() > 1 && path[0] == self.source.name
    }

    /// The refusal of `name` as a qualifier, unless it is the one there is.
    pub(crate) fn check_qualifier(&self, name: &Name, at: usize) -> Result<(), SqlError> {
        match *name == self.source.name {
            true => Ok(()),
            false => Err(self.not_the_qualifier(name.as_str(), at)),
        }
    }

    fn not_the_qualifier(&self, written: &str, at: usize) -> SqlError {
        let what = SqlErrorKind::Qualifier(part(written), part(self.source.name.as_str()));
        SqlError { what, at }
    }

    /// Where the value of `path`, written at `span`, is.
    pub(crate) fn place(&self, path: &[Name], span: Span) -> Result<Place, SqlError> {
        let mut columns = self.columns.iter();
        let column = columns.find(|(name, place)| *name == path[0] && place.leads(path));
        let (place, inside) = if self.is_qualified(path) {
            (Place::Field(Vec::new()), &path[1..])
        } else if let Some((_, column)) = column {
            (column.clone(), &path[1..])
        } else if let Some(written) = self.wrong_qualifier(path) {
            return Err(self.not_the_qualifier(&written, span.start));
        } else {
            (Place::Field(Vec::new()), path)
        };
        // In a query `a.0` is the first element of an array too, and in an
        // expression only a field.
        let is_position = |name: &Name| name.as_str().bytes().all(|b| b.is_ascii_digit());
        if inside.iter().any(is_position) {
            let what = SqlErrorKind::ArrayIndex(part(&dotted(path)));
            return Err(SqlError {
                what,
                at: span.start,
            });
        }
        Ok(place.inside(inside))
    }

    /// The start of `path` when it is meant as the qualifier and is not: it only
    /// differs from it in the case of the letters, or it is the collection, which
    /// has an alias. As a field, it would give no rows and no reason.
    fn wrong_qualifier(&self, path: &[Name]) -> Option<String> {
        let collection = &self.source.collection;
        let first = path.first().filter(|_| path.len() > 1)?.as_str();
        let last_part = collection.rsplit('.').next();
        if first.to_lowercase() == self.source.name.as_str().to_lowercase()
            || Some(first) == last_part
        {
            return Some(first.to_string());
        }
        let parts = collection.split('.').count();
        let whole = dotted(path.get(..parts).filter(|_| path.len() > parts)?);
        (whole == *collection).then_some(whole)
    }
}

/// `path` as a person writes it.
fn dotted(path: &[Name]) -> String {
    let names: Vec<_> = path.iter().map(Name::as_str).collect();
    names.join(".")
}
