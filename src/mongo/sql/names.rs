//! What a name of a `SELECT` is: a field of a collection, which is somewhere in the
//! document or in a variable, a column, or what a group has of it.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use super::ast::{Expr, Name, Select, Source, Span};
use super::error::{part, SqlError, SqlErrorKind};
use super::js::Js;

mod unqualified;

use unqualified::in_message;
pub(super) use unqualified::Within;

/// The names that a part of a `SELECT` may use.
#[derive(Clone)]
pub(crate) struct Names<'t> {
    statement: &'t str,
    collections: Rc<Collections<'t>>,
    /// How many of them there are here: an `ON` has the ones up to its own.
    visible: usize,
    documents: Documents,
    /// The part of the `SELECT` where they are.
    within: Within,
    /// The columns, also where nothing sees them, to say so of a field that does not say its
    /// collection.
    known: Rc<[(Name, &'t Expr)]>,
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

/// The collections of a `SELECT`, in order: more than one with a `JOIN`.
struct Collections<'t> {
    all: Vec<&'t Source>,
    /// The index of each one, by what qualifies its fields.
    by_name: HashMap<&'t Name, usize>,
}

/// Where the documents of the collections are.
#[derive(Clone)]
enum Documents {
    /// The document has each one under the name of its collection, as the `JOIN`s leave it.
    ByName,
    /// The document is the one of the collection `of`, and the ones of `others` are in
    /// variables, whose numbers are their indexes there.
    Of { of: usize, others: Rc<[usize]> },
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
    /// The names of `select`, the text `statement`, after its `JOIN`s.
    pub(crate) fn new(statement: &'t str, select: &'t Select) -> Result<Names<'t>, SqlError> {
        let joined = select.joins.iter().map(|join| &join.source);
        let all: Vec<_> = std::iter::once(&select.from).chain(joined).collect();
        let mut by_name = HashMap::with_capacity(all.len());
        for (i, source) in all.iter().enumerate() {
            if by_name.insert(&source.name, i).is_some() {
                let what = SqlErrorKind::DuplicateAlias(part(source.name.as_str()));
                let at = source.name_at.0;
                return Err(SqlError { what, at });
            }
        }
        let visible = all.len();
        let names = Names {
            statement,
            collections: Rc::new(Collections { all, by_name }),
            visible,
            documents: Documents::ByName,
            within: Within::Select,
            known: Rc::default(),
            columns: Vec::new(),
            expressions: Rc::default(),
            unseen: None,
            grouped: None,
            next: std::cell::Cell::new(0),
        };
        Ok(match names.is_joined() {
            true => names,
            false => names.of_first(),
        })
    }

    /// The same names before the `JOIN`s, where the only document is the one of the first
    /// collection.
    pub(super) fn of_first(&self) -> Names<'t> {
        self.of(0, Rc::default())
    }

    /// The same names with the first `visible` collections only.
    pub(super) fn with_first(&self, visible: usize) -> Names<'t> {
        Names {
            visible,
            ..self.clone()
        }
    }

    /// The same names where the document is the one of the collection `of`, and each one of
    /// `others` is in the variable of its index there.
    pub(super) fn of(&self, of: usize, others: Rc<[usize]>) -> Names<'t> {
        Names {
            documents: Documents::Of { of, others },
            ..self.clone()
        }
        .afresh()
    }

    /// The same names in another part of the `SELECT`.
    pub(super) fn within(&self, within: Within) -> Names<'t> {
        Names {
            within,
            ..self.clone()
        }
    }

    /// The same names, where a message may tell of the `columns` of the `SELECT`.
    pub(super) fn knowing(&self, columns: &[(Name, &'t Expr)]) -> Names<'t> {
        Names {
            known: columns.into(),
            ..self.clone()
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

    /// The same names with no variables yet but the ones of the documents. Two expressions
    /// that mean the same are then the same JavaScript.
    pub(super) fn afresh(&self) -> Names<'t> {
        let given = match &self.documents {
            Documents::ByName => 0,
            Documents::Of { others, .. } => others.len(),
        };
        Names {
            next: std::cell::Cell::new(given),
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

    /// The refusal of the name of a column at `span` in a `HAVING`, which `path` starts with.
    pub(super) fn column_in_having(&self, path: &[Name], span: Span) -> SqlError {
        let first = std::slice::from_ref(&self.collections.all[0].name);
        let field = in_message(&[first, path].concat());
        self.refusal(|name| SqlErrorKind::ColumnInHaving(name, field), span)
    }

    /// The number of a variable that no other expression around has.
    pub(crate) fn new_variable(&self) -> usize {
        self.next.replace(self.next.get() + 1)
    }

    /// Whether there is more than one collection. A field then has to say which one is its
    /// own, as nothing here knows which fields each one has.
    pub(super) fn is_joined(&self) -> bool {
        self.collections.all.len() > 1
    }

    /// The index of the collection whose qualifier `path` starts with. One name alone is
    /// never one, also when it is the name of a collection.
    pub(super) fn collection_of(&self, path: &[Name]) -> Option<usize> {
        self.collection_called(path.first().filter(|_| path.len() > 1)?)
    }

    fn collection_called(&self, name: &Name) -> Option<usize> {
        let found = self.collections.by_name.get(name).copied();
        found.filter(|i| *i < self.visible)
    }

    /// Whether `path` starts with what qualifies the fields of a collection.
    pub(crate) fn is_qualified(&self, path: &[Name]) -> bool {
        self.collection_of(path).is_some()
    }

    /// `path` inside its document, without what qualifies it.
    pub(super) fn inside<'p>(&self, path: &'p [Name]) -> &'p [Name] {
        &path[usize::from(self.is_qualified(path))..]
    }

    /// The collections there are here.
    fn sources(&self) -> &[&'t Source] {
        &self.collections.all[..self.visible]
    }

    /// What qualifies the fields of each collection there is here.
    pub(super) fn qualifiers(&self) -> impl Iterator<Item = &'t Name> + '_ {
        self.sources().iter().map(|source| &source.name)
    }

    /// The refusal of `name` as a qualifier, unless it is one.
    pub(crate) fn check_qualifier(&self, name: &Name, at: usize) -> Result<(), SqlError> {
        match self.collection_called(name) {
            Some(_) => Ok(()),
            // As a path that starts with it.
            None => {
                let example = || format!("{}.*", shown(&self.collections.all[0].name));
                Err(self.not_a_qualifier(&[name.clone(), name.clone()], example, at))
            }
        }
    }

    /// The refusal of the start of `path` as a qualifier. The `example` is of what to write
    /// when it is meant as something else.
    fn not_a_qualifier(
        &self,
        path: &[Name],
        example: impl FnOnce() -> String,
        at: usize,
    ) -> SqlError {
        let what = match self.wrong_qualifier(path) {
            Some((written, name)) => SqlErrorKind::Qualifier(part(&written), shown(name)),
            None => {
                let written = part(path[0].as_str());
                match self.sources() {
                    [source] => SqlErrorKind::Qualifier(written, shown(&source.name)),
                    _ => {
                        // No message shows more of them.
                        let names: Vec<_> = self.qualifiers().map(shown).take(50).collect();
                        let names = part(&names.join(", "));
                        SqlErrorKind::NotACollection(written, names, example())
                    }
                }
            }
        };
        SqlError { what, at }
    }

    /// An equality that an `ON` of the collection of index `i` could have, as an example.
    pub(super) fn equality_of(&self, i: usize) -> String {
        let name = |i: usize| shown(&self.collections.all[i].name);
        format!("{}.x = {}.y", name(i), name(0))
    }

    /// Where the document of the collection of index `i` is, if it is anywhere here.
    pub(super) fn document(&self, i: usize) -> Option<Place> {
        match &self.documents {
            Documents::ByName => {
                let name = self.collections.all[i].name.clone();
                Some(Place::Field(vec![name]))
            }
            Documents::Of { of, .. } if *of == i => Some(Place::Field(Vec::new())),
            Documents::Of { others, .. } => {
                let n = others.iter().position(|other| *other == i)?;
                Some(Place::Variable(n, Vec::new()))
            }
        }
    }

    /// Where the value of `path`, written at `span`, is.
    pub(crate) fn place(&self, path: &[Name], span: Span) -> Result<Place, SqlError> {
        let is_qualified = self.is_qualified(path);
        let mut columns = self.columns.iter().filter(|_| !is_qualified);
        let (place, inside) = if let Some(column) = columns.find(|column| column.leads(path)) {
            (column.place.clone(), &path[1..])
        } else if self.is_joined() && !is_qualified {
            return Err(self.unqualified(path, span));
        } else if let Some(grouped) = &self.grouped {
            let place = match grouped.before.place(path, span)? {
                Place::Field(path) => grouped.place_of_path(&path),
                Place::Variable(..) => None,
            };
            return place.ok_or_else(|| match (&self.unseen, path) {
                (Some(unseen), [name]) if unseen.contains(name) => {
                    self.column_in_having(path, span)
                }
                (Some(_), [name]) if name.is_in_double_quotes() => {
                    self.refusal(SqlErrorKind::QuotedInHaving, span)
                }
                _ => self.refusal(grouped.refusal, span),
            });
        } else if let Some(i) = self.collection_of(path) {
            let document = self.document(i);
            let nowhere = || self.not_a_qualifier(path, String::new, span.start);
            (document.ok_or_else(nowhere)?, &path[1..])
        } else if self.wrong_qualifier(path).is_some() {
            return Err(self.not_a_qualifier(path, String::new, span.start));
        } else {
            (Place::Field(Vec::new()), path)
        };
        // In a query `a.0` is the first element of an array too, and in an
        // expression only a field.
        if inside.iter().any(is_position) {
            let what = SqlErrorKind::ArrayIndex(part(&dotted(path)));
            return Err(SqlError {
                what,
                at: span.start,
            });
        }
        Ok(place.inside(inside))
    }

    /// The start of `path` when it is meant as the qualifier of one collection, and that
    /// qualifier: it only differs from it in the case of the letters, or it is the
    /// collection, which has an alias. As a field, it would give no rows and no reason.
    fn wrong_qualifier(&self, path: &[Name]) -> Option<(String, &'t Name)> {
        let first = path.first().filter(|_| path.len() > 1)?.as_str();
        let lower = first.to_lowercase();
        let mut meant = self.sources().iter().filter_map(|source| {
            let collection = &source.collection;
            let last_part = collection.rsplit('.').next();
            if lower == source.name.as_str().to_lowercase() || Some(first) == last_part {
                return Some((first.to_string(), &source.name));
            }
            let parts = collection.split('.').count();
            let whole = dotted(path.get(..parts).filter(|_| path.len() > parts)?);
            (whole == *collection).then_some((whole, &source.name))
        });
        let found = meant.next()?;
        meant.next().is_none().then_some(found)
    }
}

/// Whether `name` is the position of an element of an array.
fn is_position(name: &Name) -> bool {
    name.as_str().bytes().all(|b| b.is_ascii_digit())
}

/// Whether `name` may be an alias, or what qualifies a field.
pub(crate) fn is_field_name(name: &str) -> bool {
    Name::new(name, 0).is_ok()
}

/// Whether a `SELECT` can name the field at `path`, with its parts as MongoDB has them: each
/// one a name, and none a position.
pub(crate) fn is_field_path(path: &str) -> bool {
    let mut parts = path.split('.').map(|part| Name::new(part, 0));
    parts.all(|part| part.is_ok_and(|name| !is_position(&name)))
}

/// The name of a collection, for a message.
fn shown(name: &Name) -> String {
    in_message(std::slice::from_ref(name))
}

/// `path` as MongoDB has it.
pub(super) fn dotted(path: &[Name]) -> String {
    let names: Vec<_> = path.iter().map(Name::as_str).collect();
    names.join(".")
}
