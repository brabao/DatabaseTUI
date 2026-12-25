//! What to tell a person whose `SELECT` found nothing: the mistakes that give no
//! error and no rows.

use crate::i18n::{trf, Msg};

use super::ast::{CondKind, Expr, ExprKind, Item, Name, Node, Select};
use super::error::part;
use super::expr::{kind, Kind};
use super::literal::{self, DateFault};
use super::names::{Names, Place};

/// Why a `SELECT` may have found nothing. The `String`s are the parts of the
/// statement it is about, cut when they are long.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    /// A text with the digits of an `ObjectId` compared with `field`, an id.
    TextForObjectId {
        /// The field, as written.
        field: String,
    },
    /// A text with the form of a date compared with `field`.
    TextForDate {
        /// The field, or the expression that gives a date, as written.
        field: String,
    },
    /// The alias of a column in the `WHERE`, where it is a field.
    AliasInWhere {
        /// The alias.
        alias: String,
    },
    /// A name between `"` where other databases take a text.
    QuotedName {
        /// The name, without the quotes.
        name: String,
    },
}

impl Note {
    /// The text for the person, in the language of the interface.
    pub fn message(&self) -> String {
        match self {
            Note::TextForObjectId { field } => trf(Msg::SqlTextForObjectId, &[("field", field)]),
            Note::TextForDate { field } => trf(Msg::SqlTextForDate, &[("field", field)]),
            Note::AliasInWhere { alias } => trf(Msg::SqlAliasInWhere, &[("alias", alias)]),
            Note::QuotedName { name } => trf(Msg::SqlQuotedName, &[("name", name)]),
        }
    }
}

/// The notes about the `WHERE` of `select`, each one once.
pub(super) fn of_where(select: &Select, names: &Names<'_>) -> Vec<Note> {
    let mut found = Found {
        select,
        names,
        notes: Vec::new(),
    };
    if let Some(filter) = &select.filter {
        found.look(Node::Cond(filter));
    }
    found.notes
}

struct Found<'t> {
    select: &'t Select,
    names: &'t Names<'t>,
    notes: Vec<Note>,
}

impl Found<'_> {
    fn add(&mut self, note: Note) {
        if !self.notes.contains(&note) {
            self.notes.push(note);
        }
    }

    /// Looks at `node` and at what is inside it.
    fn look(&mut self, node: Node<'_>) {
        match node {
            Node::Expr(e) => {
                if let ExprKind::Field(path) = &e.kind {
                    self.look_at_field(e, path);
                }
            }
            Node::Cond(c) => match &c.kind {
                CondKind::Compare(a, _, b) => self.compared(a, [b]),
                CondKind::Between { of, low, high } => self.compared(of, [low, high]),
                CondKind::In(of, list) => self.compared(of, list),
                _ => {}
            },
        }
        for child in node.children() {
            self.look(child);
        }
    }

    fn compared<'e>(&mut self, a: &'e Expr, others: impl IntoIterator<Item = &'e Expr>) {
        self.side(a);
        for b in others {
            self.side(b);
            self.pair(a, b);
            self.pair(b, a);
        }
    }

    /// Looks at a whole side of a comparison.
    fn side(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Field(path) if path.len() == 1 && path[0].is_in_double_quotes() => {
                let name = part(path[0].as_str());
                self.add(Note::QuotedName { name });
            }
            _ => {}
        }
    }

    /// Looks at `value` compared with `field`.
    fn pair(&mut self, field: &Expr, value: &Expr) {
        let ExprKind::Text(text) = &value.kind else {
            return;
        };
        let last = match &field.kind {
            ExprKind::Field(path) => path.last().map(Name::as_str),
            _ => None,
        };
        let written = || part(self.names.text(field.span));
        if literal::object_id(text).is_some() && last.is_some_and(|name| name.ends_with("_id")) {
            let field = written();
            self.add(Note::TextForObjectId { field });
        }
        let is_date = !matches!(literal::timestamp(text), Err(DateFault::Form));
        if is_date && (last.is_some() || kind(field) == Some(Kind::Date)) {
            let field = written();
            self.add(Note::TextForDate { field });
        }
    }

    /// Looks for the alias of a column in the field `e`, with this `path`. An
    /// alias that is the name of the same field says nothing wrong.
    fn look_at_field(&mut self, e: &Expr, path: &[Name]) {
        if self.names.is_qualified(path) {
            return;
        }
        let place = |e: &Expr| match &e.kind {
            ExprKind::Field(path) => self.names.place(path, e.span).ok(),
            _ => None,
        };
        let is_alias = self.select.items.iter().any(|item| match item {
            Item::Value(value, Some(alias)) => {
                let same = Place::Field(vec![alias.name.clone()]);
                alias.name == path[0] && place(value) != Some(same)
            }
            _ => false,
        });
        if is_alias && place(e).is_some() {
            let alias = part(path[0].as_str());
            self.add(Note::AliasInWhere { alias });
        }
    }
}
