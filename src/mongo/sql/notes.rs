//! What to tell a person about the mistakes that give no error: no rows, or wrong ones.

use std::collections::HashMap;

use crate::i18n::{trf, Msg};

use super::ast::{
    Aggregate, Comparison, CondKind, Expr, ExprKind, Function, Item, JoinKind, Name, Node, Select,
};
use super::error::part;
use super::expr::{kind, Kind};
use super::literal::{self, DateFault};
use super::names::{Names, Place};

/// Why a `SELECT` may have found nothing, or something wrong. The `String`s are the parts of the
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
    /// The catalog of another database in a `FROM`, where it is a collection.
    Catalog {
        /// The name, as in the `FROM`.
        name: String,
    },
}

impl Note {
    /// The text for the person, in the language of the interface.
    pub fn message(&self) -> String {
        match self {
            Note::TextForObjectId { field } => trf(Msg::SqlTextForObjectId, &[("field", field)]),
            Note::TextForDate { field } => trf(Msg::SqlTextForDate, &[("field", field)]),
            Note::Catalog { name } => trf(Msg::SqlCatalog, &[("name", name)]),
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

/// The notes of a `SELECT`, each one once and up to [`MAX_NOTES`] of each list.
#[derive(Default)]
pub(super) struct Notes {
    /// All of them, for when nothing was found.
    pub(super) all: Vec<Note>,
    /// The ones to tell also when something was found.
    pub(super) with_rows: Vec<Note>,
}

/// Where a part of a `SELECT` is, for what the rows found say of it.
#[derive(Clone, Copy, PartialEq)]
enum At {
    /// The `WHERE` or the `ON` of an inner `JOIN`, or a part of its `AND`: a row found proves
    /// it true, so it was read as it was meant. Not so for a `<>`, which a value that was
    /// misread makes true: it counts as [`At::Inside`].
    Proved,
    /// Anywhere else in a `WHERE` or an `ON`.
    Inside,
    /// Another clause.
    Elsewhere,
}

/// The notes about `select`.
pub(super) fn of(select: &Select, names: &Names<'_>) -> Notes {
    let aliases = select.items.iter().filter_map(|item| match item {
        Item::Value(value, Some(alias)) => Some((&alias.name, value)),
        _ => None,
    });
    let mut found = Found {
        aliases: aliases.collect(),
        names,
        notes: Notes::default(),
    };
    let joined = select.joins.iter().map(|join| &join.source);
    for source in std::iter::once(&select.from).chain(joined) {
        let name = part(&source.collection);
        let first = name.split('.').next().unwrap_or_default();
        let catalogs = ["information_schema", "pg_catalog"];
        if catalogs.iter().any(|c| c.eq_ignore_ascii_case(first)) {
            found.add(Note::Catalog { name }, false);
        }
    }
    if let Some(filter) = &select.filter {
        found.look(Node::Cond(filter), At::Proved);
    }
    for join in &select.joins {
        let at = match join.kind {
            JoinKind::Inner => At::Proved,
            // The rows of the left side come whatever it says.
            JoinKind::Left => At::Inside,
        };
        found.look(Node::Cond(&join.on), at);
    }
    let columns = select.items.iter().filter_map(|item| match item {
        Item::Value(column, _) => Some(Node::Expr(column)),
        Item::All(_) | Item::AllOf(..) => None,
    });
    let group = select.group.iter().map(Node::Expr);
    let having = select.having.iter().map(Node::Cond);
    let order = select.order.iter().map(|order| Node::Expr(&order.by));
    for node in columns.chain(group).chain(having).chain(order) {
        found.look_for_aggregates(node);
        found.look(node, At::Elsewhere);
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
    notes: Notes,
}

impl Found<'_> {
    fn is_full(&self) -> bool {
        let Notes { all, with_rows } = &self.notes;
        all.len() >= MAX_NOTES && with_rows.len() >= MAX_NOTES
    }

    /// Adds `note`, also for when something was found where `with_rows`.
    fn add(&mut self, note: Note, with_rows: bool) {
        let Notes {
            all,
            with_rows: some,
        } = &mut self.notes;
        for list in [Some(all), with_rows.then_some(some)].into_iter().flatten() {
            if list.len() < MAX_NOTES && !list.contains(&note) {
                list.push(note.clone());
            }
        }
    }

    /// Looks at `node`, which is `at` there, and at what is inside it.
    fn look(&mut self, node: Node<'_>, at: At) {
        if self.is_full() {
            return;
        }
        let mut inside = match at {
            At::Proved => At::Inside,
            at => at,
        };
        match node {
            Node::Expr(e) => match &e.kind {
                ExprKind::Field(path) if at != At::Elsewhere => self.look_at_field(e, path),
                ExprKind::CaseOf { of, branches, .. } => {
                    self.compared(of, branches.iter().map(|(when, _)| when), at);
                }
                ExprKind::Call(Function::NullIf, args) => {
                    if let [a, b] = args.as_slice() {
                        self.both(a, b, at);
                    }
                }
                _ => {}
            },
            Node::Cond(c) => match &c.kind {
                CondKind::And(_) => inside = at,
                CondKind::Compare(a, Comparison::NotEqual, b) => self.both(a, b, inside),
                CondKind::Compare(a, _, b) => self.both(a, b, at),
                CondKind::Between { of, low, high } => self.compared(of, [low, high], at),
                CondKind::In(of, list) => {
                    // A row found may be of a value that was read right.
                    let is_misread = |e| self.is_quoted(of, e) || self.is_date(of, e);
                    let at = match list.iter().all(is_misread) {
                        true => at,
                        false => inside,
                    };
                    self.compared(of, list, at);
                }
                _ => {}
            },
        }
        for child in node.children() {
            self.look(child, inside);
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
                self.notes.all.len() < MAX_NOTES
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

    /// Looks at `a` and `b`, compared with each other.
    fn both(&mut self, a: &Expr, b: &Expr, at: At) {
        self.quoted(b, a, at);
        self.compared(a, [b], at);
    }

    /// Looks at `a`, compared with each one of `others`.
    fn compared<'e>(&mut self, a: &'e Expr, others: impl IntoIterator<Item = &'e Expr>, at: At) {
        for b in others {
            if self.is_full() {
                return;
            }
            self.quoted(a, b, at);
            self.pair(a, b, at);
            self.pair(b, a, at);
        }
    }

    /// Whether `e`, compared with `other`, is a name between `"` that may be meant as a text.
    /// Where `other` has no field, `e` has to be one, and its quotes are right.
    fn is_quoted(&self, other: &Expr, e: &Expr) -> bool {
        let is_name = as_field(Node::Expr(e))
            .is_some_and(|(_, path)| path.len() == 1 && path[0].is_in_double_quotes());
        is_name && Node::Expr(other).any(&mut |node| as_field(node).is_some())
    }

    fn quoted(&mut self, other: &Expr, e: &Expr, at: At) {
        if !self.is_quoted(other, e) {
            return;
        }
        if let ExprKind::Field(path) = &e.kind {
            let name = part(path[0].as_str());
            self.add(Note::QuotedName { name }, at != At::Proved);
        }
    }

    /// Whether `value` is a text with the form of a date, and `field` may be one.
    fn is_date(&self, field: &Expr, value: &Expr) -> bool {
        let ExprKind::Text(text) = &value.kind else {
            return false;
        };
        // The greatest date of a group is a date.
        let of = match &field.kind {
            ExprKind::Aggregate(Aggregate::Min(of) | Aggregate::Max(of)) => of,
            _ => field,
        };
        let is_date = !matches!(
            literal::timestamp(text),
            Err(DateFault::Form | DateFault::Year)
        );
        is_date && (matches!(of.kind, ExprKind::Field(_)) || kind(of) == Some(Kind::Date))
    }

    /// Looks at `value` compared with `field`.
    fn pair(&mut self, field: &Expr, value: &Expr, at: At) {
        let ExprKind::Text(text) = &value.kind else {
            return;
        };
        let last = match &field.kind {
            ExprKind::Field(path) => path.last().map(Name::as_str),
            _ => None,
        };
        let written = || part(self.names.text(field.span));
        let is_id = last.is_some_and(|name| name.ends_with("_id")) && at != At::Elsewhere;
        if is_id && literal::object_id(text).is_some() {
            let field = written();
            self.add(Note::TextForObjectId { field }, false);
        }
        if self.is_date(field, value) {
            let field = written();
            self.add(Note::TextForDate { field }, at != At::Proved);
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
            self.add(Note::AliasInWhere { alias }, false);
        }
    }
}
