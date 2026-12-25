//! What to tell a person whose `SELECT` found nothing: the mistakes that give no
//! error and no rows.

use std::collections::{HashMap, HashSet};

use crate::i18n::{trf, Msg};

use super::ast::{CondKind, Expr, ExprKind, Item, Name, Node, Select};
use super::error::part;
use super::expr::{kind, Kind};
use super::literal::{self, DateFault};
use super::names::{Names, Place};

/// Why a `SELECT` may have found nothing. The `String`s are the parts of the
/// statement it is about, cut when they are long.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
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
    /// The alias of a column in the `WHERE` or in an aggregate, where it is a field.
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
            Note::QuotedName { name } => {
                // As SQL writes each one, with its quote doubled inside.
                let field = format!("\"{}\"", name.replace('"', "\"\""));
                let text = format!("'{}'", name.replace('\'', "''"));
                trf(Msg::SqlQuotedName, &[("name", &field), ("text", &text)])
            }
        }
    }
}

/// The most notes of a statement: with more, nobody would read them.
const MAX_NOTES: usize = 5;

/// The notes about the `WHERE`, each `ON` and the aggregates of `select`, each one once, up
/// to [`MAX_NOTES`].
pub(super) fn of(select: &Select, names: &Names<'_>) -> Vec<Note> {
    let aliases = select.items.iter().filter_map(|item| match item {
        Item::Value(value, Some(alias)) => Some((&alias.name, value)),
        _ => None,
    });
    let mut found = Found {
        aliases: aliases.collect(),
        names,
        seen: HashSet::new(),
        notes: Vec::new(),
    };
    if let Some(filter) = &select.filter {
        found.look(Node::Cond(filter));
    }
    for join in &select.joins {
        found.look(Node::Cond(&join.on));
    }
    let columns = select.items.iter().filter_map(|item| match item {
        Item::Value(column, _) => Some(Node::Expr(column)),
        Item::All(_) | Item::AllOf(..) => None,
    });
    let having = select.having.iter().map(Node::Cond);
    let order = select.order.iter().map(|order| Node::Expr(&order.by));
    for node in columns.chain(having).chain(order) {
        found.look_for_aggregates(node);
    }
    found.notes
}

/// The path of `node`, when it is a field, and the field.
fn as_field(node: Node<'_>) -> Option<(&Expr, &[Name])> {
    match node {
        Node::Expr(e) => match &e.kind {
            ExprKind::Field(path) => Some((e, path)),
            _ => None,
        },
        Node::Cond(_) => None,
    }
}

struct Found<'t> {
    /// The columns with an alias, by it.
    aliases: HashMap<&'t Name, &'t Expr>,
    names: &'t Names<'t>,
    seen: HashSet<Note>,
    notes: Vec<Note>,
}

impl Found<'_> {
    fn is_full(&self) -> bool {
        self.notes.len() >= MAX_NOTES
    }

    fn add(&mut self, note: Note) {
        if !self.is_full() && self.seen.insert(note.clone()) {
            self.notes.push(note);
        }
    }

    /// Looks at `node` and at what is inside it.
    fn look(&mut self, node: Node<'_>) {
        if self.is_full() {
            return;
        }
        match node {
            Node::Expr(e) => {
                if let ExprKind::Field(path) = &e.kind {
                    self.look_at_field(e, path);
                }
            }
            Node::Cond(c) => match &c.kind {
                CondKind::Compare(a, _, b) => {
                    self.quoted(b, a);
                    self.compared(a, [b]);
                }
                CondKind::Between { of, low, high } => self.compared(of, [low, high]),
                CondKind::In(of, list) => self.compared(of, list),
                _ => {}
            },
        }
        for child in node.children() {
            self.look(child);
        }
    }

    /// Looks for the alias of a column in the aggregates in `node`. In `SUM(a) AS a`, the
    /// name is the field that it seems to be.
    fn look_for_aggregates(&mut self, node: Node<'_>) {
        node.walk(&mut |node| {
            let Node::Expr(e) = node else {
                return true;
            };
            if !matches!(e.kind, ExprKind::Aggregate(_)) {
                return true;
            }
            node.walk(&mut |node| {
                if let Some((e, path)) = as_field(node) {
                    let column = self.aliases.get(&path[0]);
                    if !column.is_some_and(|column| self.uses(column, &path[0])) {
                        self.look_at_field(e, path);
                    }
                }
                !self.is_full()
            });
            false
        });
    }

    /// Whether `column` has the field of the document called `name` in it.
    fn uses(&self, column: &Expr, name: &Name) -> bool {
        Node::Expr(column).any(&mut |node| {
            as_field(node).is_some_and(|(_, path)| self.names.inside(path).first() == Some(name))
        })
    }

    fn compared<'e>(&mut self, a: &'e Expr, others: impl IntoIterator<Item = &'e Expr>) {
        for b in others {
            if self.is_full() {
                return;
            }
            self.quoted(a, b);
            self.pair(a, b);
            self.pair(b, a);
        }
    }

    /// Looks at `e`, compared with `other`. Where `other` has no field, `e` has to
    /// be one, and its quotes are right.
    fn quoted(&mut self, other: &Expr, e: &Expr) {
        let ExprKind::Field(path) = &e.kind else {
            return;
        };
        let is_field = |node: Node<'_>| match node {
            Node::Expr(e) => matches!(e.kind, ExprKind::Field(_)),
            Node::Cond(_) => false,
        };
        let is_quoted = path.len() == 1 && path[0].is_in_double_quotes();
        if is_quoted && Node::Expr(other).any(&mut |node| is_field(node)) {
            let name = part(path[0].as_str());
            self.add(Note::QuotedName { name });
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
        let is_date = !matches!(
            literal::timestamp(text),
            Err(DateFault::Form | DateFault::Year)
        );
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
        let is_alias = self.aliases.get(&path[0]).is_some_and(|value| {
            let same = Place::Field(vec![path[0].clone()]);
            place(value) != Some(same)
        });
        if is_alias && place(e).is_some() {
            let alias = part(path[0].as_str());
            self.add(Note::AliasInWhere { alias });
        }
    }
}
