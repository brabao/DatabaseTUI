//! What a name of a `SELECT` is: a field of the document, a column, or what a
//! group has of it.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use super::ast::{Expr, Name, Source, Span};
use super::error::{part, SqlError, SqlErrorKind};
use super::js::Js;

/// The names that a part of a `SELECT` may use.
#[derive(Clone)]
pub(crate) struct Names<'t> {
    statement: &'t str,
    source: &'t Source,
    /// The columns, which only an `ORDER BY` knows. One goes before a field of
    /// the same name.
    columns: Vec<Column>,
    /// The expressions of the columns, which only an `ORDER BY` knows too, written
    /// [without them](Self::of_fields).
    expressions: Rc<Texts<()>>,
    /// The names of the columns when this is a `HAVING`, which does not see them, to
    /// say so.
    unseen: Option<Vec<Name>>,
    /// What there is in the place of the documents, after a `$group`.
    grouped: Option<Rc<Grouped<'t>>>,
    /// The number of the next variable.
    next: std::cell::Cell<usize>,
}

/// A column that an expression names.
#[derive(Debug, Clone)]
pub(crate) struct Column {
    pub(crate) name: Name,
    /// Where its value is.
    pub(crate) place: Place,
    /// Whether a path that starts with `name` is inside the column: it is a
    /// field with another name. With the name of the column in both, it is the
    /// document that has the part.
    pub(crate) has_parts: bool,
}

impl Column {
    /// Whether the value of `path` is in this column.
    fn leads(&self, path: &[Name]) -> bool {
        self.name == path[0] && (path.len() == 1 || self.has_parts)
    }
}

/// What there is of each of some expressions, by their JavaScript, written
/// [afresh](Names::afresh): the ones that mean the same are one.
#[derive(Debug, Clone)]
pub(super) struct Texts<T> {
    by_text: HashMap<String, T>,
    /// The numbers of [parts](Expr::parts) that they have.
    parts: BTreeSet<usize>,
}

impl<T> Default for Texts<T> {
    fn default() -> Texts<T> {
        Texts {
            by_text: HashMap::new(),
            parts: BTreeSet::new(),
        }
    }
}

impl<T> Texts<T> {
    /// Whether `e`, which is `text`, is a new one. It then has `value`.
    pub(super) fn insert(&mut self, e: &Expr, text: String, value: T) -> bool {
        let is_new = !self.by_text.contains_key(&text);
        if is_new {
            self.parts.extend(e.parts());
            self.by_text.insert(text, value);
        }
        is_new
    }

    pub(super) fn get(&self, text: &str) -> Option<&T> {
        self.by_text.get(text)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.by_text.is_empty()
    }
}

/// What a `$group` leaves: the values that it has calculated, and no document.
pub(super) struct Grouped<'t> {
    /// The names before it, in which its values are written.
    pub(super) before: Names<'t>,
    /// The path to each value, by what it is [before](Self::before) the group.
    pub(super) places: Rc<Texts<Vec<Name>>>,
    /// The ones in `places` that are not there after all.
    pub(super) without: HashSet<String>,
    /// The refusal of what is not one of its values.
    pub(super) refusal: fn(String) -> SqlErrorKind,
}

impl Grouped<'_> {
    /// Where the value that is `js` before the group is.
    pub(super) fn place(&self, js: &Js) -> Option<Place> {
        let text = js.to_string();
        let path = self.places.get(&text)?;
        if self.without.contains(&text) {
            return None;
        }
        Some(Place::Field(path.clone()))
    }

    /// Where the value that is at `path` before the group is: it, or what it is
    /// inside of, is a value of the group.
    fn place_of_path(&self, path: &[Name]) -> Option<Place> {
        (1..=path.len()).rev().find_map(|n| {
            let (start, inside) = path.split_at(n);
            let start = self.place(&Js::Field(start.to_vec()))?;
            Some(start.inside(inside))
        })
    }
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
    /// The place of `path` inside this one.
    fn inside(mut self, path: &[Name]) -> Place {
        match &mut self {
            Place::Field(to) | Place::Variable(_, to) => to.extend_from_slice(path),
        }
        self
    }

    /// The value there.
    pub(super) fn value(self) -> Js {
        match self {
            Place::Field(path) => Js::Field(path),
            Place::Variable(n, path) => variable(n, path),
        }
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
            expressions: Rc::default(),
            unseen: None,
            grouped: None,
            next: std::cell::Cell::new(0),
        }
    }

    /// The same names, and `columns`.
    pub(crate) fn with_columns(&self, columns: Vec<Column>) -> Names<'t> {
        Names {
            columns,
            ..self.clone()
        }
    }

    /// The same names, and the [expressions](Self::expressions) of the columns.
    pub(super) fn with_expressions(&self, expressions: Texts<()>) -> Names<'t> {
        Names {
            expressions: Rc::new(expressions),
            ..self.clone()
        }
    }

    /// The expressions of the columns.
    pub(super) fn expressions(&self) -> &Texts<()> {
        &self.expressions
    }

    /// How many [parts](Expr::parts) the expressions have whose value is known as a
    /// whole, less than `most` and from the most to the least.
    pub(super) fn known_parts(&self, most: usize) -> Vec<usize> {
        let mut known: BTreeSet<_> = self.expressions.parts.range(..most).collect();
        if let Some(grouped) = &self.grouped {
            known.extend(grouped.places.parts.range(..most));
        }
        known.into_iter().rev().copied().collect()
    }

    /// The same names with none of the columns, written [afresh](Self::afresh).
    pub(super) fn of_fields(&self) -> Names<'t> {
        Names {
            columns: Vec::new(),
            expressions: Rc::default(),
            ..self.afresh()
        }
    }

    /// The same names in a `HAVING`, which does not see the columns, called `unseen`.
    pub(crate) fn in_having(&self, unseen: Vec<Name>) -> Names<'t> {
        Names {
            unseen: Some(unseen),
            ..self.clone()
        }
    }

    /// The names after a group.
    pub(super) fn after(grouped: Grouped<'t>) -> Names<'t> {
        let before = grouped.before.afresh();
        Names {
            grouped: Some(Rc::new(grouped)),
            ..before
        }
    }

    /// What there is after a group, if these are the names after one.
    pub(super) fn grouped(&self) -> Option<&Grouped<'t>> {
        self.grouped.as_deref()
    }

    /// The names of the documents of the collection.
    pub(super) fn of_documents(&self) -> &Names<'t> {
        match &self.grouped {
            Some(grouped) => grouped.before.of_documents(),
            None => self,
        }
    }

    /// The same names with no variables yet. Two expressions that mean the same are
    /// then the same JavaScript.
    pub(super) fn afresh(&self) -> Names<'t> {
        Names {
            next: std::cell::Cell::new(0),
            ..self.clone()
        }
    }

    /// What the person wrote at `span`.
    pub(crate) fn text(&self, span: Span) -> &'t str {
        &self.statement[span.start..span.end]
    }

    /// The refusal of what is at `span`.
    pub(super) fn refusal(
        &self,
        what: impl FnOnce(String) -> SqlErrorKind,
        span: Span,
    ) -> SqlError {
        SqlError {
            what: what(part(self.text(span))),
            at: span.start,
        }
    }

    /// The refusal of the name of a column at `span` in a `HAVING`.
    pub(super) fn column_in_having(&self, span: Span) -> SqlError {
        let field = part(&self.qualified(span));
        self.refusal(|name| SqlErrorKind::ColumnInHaving(name, field), span)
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

    /// The name at `span`, with what qualifies it as a field.
    pub(super) fn qualified(&self, span: Span) -> String {
        let (name, field) = (self.source.name.as_str(), self.text(span));
        match name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            true => format!("{name}.{field}"),
            false => format!("\"{}\".{field}", name.replace('"', "\"\"")),
        }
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
        let is_qualified = self.is_qualified(path);
        let mut columns = self.columns.iter().filter(|_| !is_qualified);
        let (place, inside) = if let Some(column) = columns.find(|column| column.leads(path)) {
            (column.place.clone(), &path[1..])
        } else if let Some(grouped) = &self.grouped {
            let place = match grouped.before.place(path, span)? {
                Place::Field(path) => grouped.place_of_path(&path),
                Place::Variable(..) => None,
            };
            return place.ok_or_else(|| match (&self.unseen, path) {
                (Some(unseen), [name]) if unseen.contains(name) => self.column_in_having(span),
                (Some(_), [name]) if name.is_in_double_quotes() => {
                    self.refusal(SqlErrorKind::QuotedInHaving, span)
                }
                _ => self.refusal(grouped.refusal, span),
            });
        } else if is_qualified {
            (Place::Field(Vec::new()), &path[1..])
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
