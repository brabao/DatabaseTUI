//! What to say of a field that does not say its collection, in a `SELECT` with a `JOIN`.
//!
//! What a message says to write is always something that the `SELECT` takes in that place: the
//! name may be a column, which only a `GROUP BY` and an `ORDER BY` see, or a collection, or a
//! field; and after a group there are only the fields that it has.

use super::super::ast::{Expr, ExprKind, Name, Node, Span};
use super::super::error::{cut, is_hidden, part, SqlError, SqlErrorKind};
use super::super::group::is_constant;
use super::super::words;
use super::{dotted, is_position, Names};
use crate::lang::token::TokenKind;
use crate::sql::{self, Dialect};

/// The part of a `SELECT` where a name is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::mongo::sql) enum Within {
    /// Where there may be an aggregate, once there are groups.
    Select,
    Where,
    On,
    GroupBy,
    /// Inside an aggregate.
    Aggregate,
}

/// A field without its collection, and where it is.
#[derive(Clone, Copy)]
struct Bare<'t> {
    path: &'t [Name],
    span: Span,
}

impl<'t> Names<'t> {
    /// The refusal of the field `path`, at `span`, that does not say its collection.
    pub(super) fn unqualified(&self, path: &[Name], span: Span) -> SqlError {
        let bare = Bare { path, span };
        let column = match self.column_of(path) {
            Ok(column) => column,
            // A column is only what it is with the names in it.
            Err((bare, is_in_aggregate)) => {
                return match is_in_aggregate {
                    true => self
                        .of_documents()
                        .within(Within::Aggregate)
                        .refused(bare, None),
                    false => self.within(Within::Select).refused(bare, None),
                };
            }
        };
        self.refused(bare, column)
    }

    /// The refusal of `bare`, whose name is also the one of `column`.
    fn refused(&self, bare: Bare<'_>, column: Option<&Expr>) -> SqlError {
        let Bare { path, span } = bare;
        if path.len() > 1 {
            return self.refused_path(bare, column);
        }
        let name = &path[0];
        let text = part(self.text(span));
        let is_field = column.is_some_and(|column| self.is_only_field(column, name));
        let what = match column.filter(|_| !is_field) {
            Some(column) => self.is_column(text, name, column),
            None => self.is_no_column(text, name, is_field),
        };
        let at = span.start;
        SqlError { what, at }
    }

    /// The refusal of `name`, written `text`, the name of `column`, which is not only the field
    /// called so.
    fn is_column(&self, text: String, name: &Name, column: &'t Expr) -> SqlErrorKind {
        use SqlErrorKind::*;
        if let Some(later) = self.later(column) {
            return later;
        }
        let expression = self.expression(column);
        // The fields that there are for sure, and that have that name.
        let fields = match (&self.grouped, self.within) {
            (Some(_), _) => self.candidates(std::slice::from_ref(name)),
            (None, within) => self.used(std::slice::from_ref(name), within != Within::GroupBy),
        };
        let field = shown(&fields);
        let refusal = match self.within {
            Within::Select => None,
            Within::Where => Some(AggregateInWhere as fn(String) -> SqlErrorKind),
            Within::On => Some(AggregateInOn as fn(String) -> SqlErrorKind),
            Within::GroupBy => Some(AggregateInGroupBy as fn(String) -> SqlErrorKind),
            Within::Aggregate => Some(NestedAggregate as fn(String) -> SqlErrorKind),
        };
        let is_aggregate = |node: Node<'_>| match node {
            Node::Expr(e) => matches!(e.kind, ExprKind::Aggregate(_)),
            Node::Cond(_) => false,
        };
        let refusal = refusal.filter(|_| Node::Expr(column).any(&mut |node| is_aggregate(node)));
        let path = std::slice::from_ref(name);
        match (refusal, field) {
            (None, None) if self.within == Within::GroupBy && is_constant(column) => {
                ConstantInGroupBy(text, shown(&self.candidates(path)).unwrap_or_default())
            }
            (Some(refusal), None) => refusal(expression.unwrap_or(text)),
            (Some(_), Some(field)) => {
                let is_before = matches!(self.within, Within::Where | Within::On);
                match expression.filter(|_| is_before) {
                    Some(expression) => AggregateOrField(text, expression, field),
                    None => NoQualifier(text, field),
                }
            }
            // A `GROUP BY` does see a column, when there is no such field.
            (None, Some(field)) if self.within == Within::GroupBy => NoQualifier(text, field),
            (None, Some(field)) => match expression {
                Some(expression) => ColumnNotSeenOrField(text, expression, field),
                None => ColumnOrField(text, field),
            },
            (None, None) => ColumnNotSeen(text, expression),
        }
    }

    /// The refusal of `column` where a collection that it uses is not joined yet.
    fn later(&self, column: &Expr) -> Option<SqlErrorKind> {
        self.fields(column).into_iter().find_map(|(path, ..)| {
            let i = *self.collections.by_name.get(&path[0])?;
            let is_later = i >= self.visible;
            is_later.then(|| SqlErrorKind::LaterCollection(part(path[0].as_str())))
        })
    }

    /// The refusal of `name`, written `text`, which can only be a field, unless it is the name of
    /// a collection. It is certainly one when it `is_field`.
    fn is_no_column(&self, text: String, name: &Name, is_field: bool) -> SqlErrorKind {
        use SqlErrorKind::*;
        let path = std::slice::from_ref(name);
        let fields = self.candidates(path);
        if let Some(grouped) = self.grouped.as_ref().filter(|_| fields.is_empty()) {
            let refused = (grouped.refusal)(text.clone());
            if matches!(refused, DistinctOrder(_)) {
                return refused;
            }
        }
        if self.collections.by_name.contains_key(name) && !is_field {
            return CollectionAsField(text, self.field_of(name));
        }
        if is_position(name) {
            return ArrayIndex(text);
        }
        match (shown(&fields), name.is_in_double_quotes()) {
            (Some(field), true) => QuotedNoQualifier(text, field),
            (Some(field), false) => NoQualifier(text, field),
            (None, true) => QuotedInHaving(text),
            (None, false) => NoQualifierInGroup(text, self.example(path)),
        }
    }

    /// The refusal of a path of two parts or more, whose first one is no collection here but may
    /// be the name of `column`.
    fn refused_path(&self, bare: Bare<'_>, column: Option<&Expr>) -> SqlError {
        let Bare { path, span } = bare;
        let at = span.start;
        if self.collections.by_name.contains_key(&path[0]) {
            let what = SqlErrorKind::LaterCollection(part(path[0].as_str()));
            return SqlError { what, at };
        }
        if let Some(name) = path.iter().find(|name| is_position(name)) {
            let what = match path[0] == *name {
                true => SqlErrorKind::ArrayIndex(part(name.as_str())),
                false => SqlErrorKind::ArrayIndex(part(&dotted(path))),
            };
            return SqlError { what, at };
        }
        if let Some(column) = column {
            let fields = self.candidates(path);
            let field = shown(&fields).unwrap_or_else(|| self.example(path));
            let text = part(self.text(span));
            // Nothing of a collection that is not joined yet can be written here.
            let inside = match &column.kind {
                _ if self.later(column).is_some() => None,
                ExprKind::Field(column) => Some([column, &path[1..]].concat()),
                _ => return self.not_a_qualifier(path, || self.example(path), at),
            };
            let is_shown = |inside: &Vec<Name>| fields.iter().take(MOST_SHOWN).any(|f| f == inside);
            let what = match inside.filter(|inside| !is_shown(inside)) {
                Some(inside) => SqlErrorKind::FieldOrColumnPart(text, field, in_message(&inside)),
                None => SqlErrorKind::NoQualifier(text, field),
            };
            return SqlError { what, at };
        }
        self.not_a_qualifier(path, || self.example(path), at)
    }

    /// The column called as the start of `path`, with its fields all qualified. When one is not,
    /// it is what is wrong first: it is given, with whether it is in an aggregate. But a name that
    /// leads to itself, as in `SUM(a) AS a`, is of no column.
    fn column_of(&self, path: &[Name]) -> Result<Option<&'t Expr>, (Bare<'t>, bool)> {
        let mut seen = vec![&path[0]];
        let mut found: Option<(Bare<'t>, bool)> = None;
        loop {
            let name = seen[seen.len() - 1];
            let known = self.known.iter().find(|(known, _)| known == name);
            let Some((_, column)) = known else {
                // It is the first one, or a field in the last column.
                return found.map_or(Ok(None), Err);
            };
            let Some((bare, is_in_aggregate)) = self.first_bare(column) else {
                return match found {
                    None => Ok(Some(column)),
                    Some(found) => Err(found),
                };
            };
            if bare.path[0] == *seen[0] {
                return Ok(None);
            }
            if seen.contains(&&bare.path[0]) {
                return found.map_or(Ok(None), Err);
            }
            seen.push(&bare.path[0]);
            found = Some((bare, is_in_aggregate));
        }
    }

    /// The first field in `column` that does not say its collection, and whether it is in an
    /// aggregate.
    fn first_bare(&self, column: &'t Expr) -> Option<(Bare<'t>, bool)> {
        self.fields(column)
            .into_iter()
            .find_map(|(path, span, is_in_aggregate)| {
                let is_bare = path.len() == 1 || !self.collections.by_name.contains_key(&path[0]);
                is_bare.then_some((Bare { path, span }, is_in_aggregate))
            })
    }

    /// The fields in `column`, in order, each with whether it is in an aggregate.
    fn fields(&self, column: &'t Expr) -> Vec<(&'t [Name], Span, bool)> {
        fn look<'t>(node: Node<'t>, is_inside: bool, to: &mut Vec<(&'t [Name], Span, bool)>) {
            let mut is_inside = is_inside;
            if let Node::Expr(e) = node {
                is_inside |= matches!(e.kind, ExprKind::Aggregate(_));
                if let ExprKind::Field(path) = &e.kind {
                    to.push((path, e.span, is_inside));
                }
            }
            for child in node.children() {
                look(child, is_inside, to);
            }
        }
        let mut all = Vec::new();
        look(Node::Expr(column), false, &mut all);
        all
    }

    /// Whether `column` is only the field called `name` of a document, or of a collection.
    pub(in crate::mongo::sql) fn is_only_field(&self, column: &Expr, name: &Name) -> bool {
        match &column.kind {
            ExprKind::Field(path) => self.inside(path) == std::slice::from_ref(name),
            _ => false,
        }
    }

    /// `path` as a field of each collection there is here, where a column has it; in an
    /// aggregate too, or not.
    fn used(&self, path: &[Name], in_aggregates: bool) -> Vec<Vec<Name>> {
        let mut used = self.of_each(path);
        let columns = self
            .known
            .iter()
            .flat_map(|(_, column)| self.fields(column));
        let columns = columns.filter(|(.., is_in_aggregate)| in_aggregates || !is_in_aggregate);
        let columns: Vec<_> = columns.map(|(path, ..)| path).collect();
        used.retain(|path| columns.iter().any(|column| column.starts_with(path)));
        used
    }

    /// `path` as a field of each collection there is here, where it may be written: any of them,
    /// but only what a group has after it, and what gives the columns in a `GROUP BY`, when one
    /// does.
    fn candidates(&self, path: &[Name]) -> Vec<Vec<Name>> {
        let mut all = self.of_each(path);
        if self.grouped.is_some() {
            all.retain(|path| self.is_there(path));
        } else if self.within == Within::GroupBy {
            let used = self.used(path, false);
            if !used.is_empty() {
                return used;
            }
        }
        all
    }

    /// Whether the group has `path`, which says its collection.
    fn is_there(&self, path: &[Name]) -> bool {
        self.place(path, Span { start: 0, end: 0 }).is_ok()
    }

    fn of_each(&self, path: &[Name]) -> Vec<Vec<Name>> {
        let of = |name: &Name| [std::slice::from_ref(name), path].concat();
        self.qualifiers().map(of).collect()
    }

    /// One way to write `path`: of a collection where a column has the start of it, if there is
    /// one, and in an aggregate when a group does not have it.
    fn example(&self, path: &[Name]) -> String {
        let used = self.used(&path[..1], true);
        let first = |mut all: Vec<Vec<Name>>| {
            let is_used = |path: &Vec<Name>| used.iter().any(|used| path.starts_with(used));
            let i = all.iter().position(is_used).unwrap_or(0);
            (i < all.len()).then(|| all.swap_remove(i))
        };
        match first(self.candidates(path)) {
            Some(path) => in_message(&path),
            None => {
                let path = first(self.of_each(path)).unwrap_or_default();
                cut(format!("MAX({})", written(&path)))
            }
        }
    }

    /// A field of the collection `name`, as an example that may be written here.
    fn field_of(&self, name: &Name) -> String {
        let id = [name.clone(), Name::internal("_id", None)];
        if self.grouped.is_some() && !self.is_there(&id) {
            return cut(format!("MAX({})", written(&id)));
        }
        if self.within == Within::GroupBy {
            // One that gives the column where it is.
            let columns = self
                .known
                .iter()
                .flat_map(|(_, column)| self.fields(column));
            let mut columns = columns.filter(|(path, _, is_in_aggregate)| {
                !is_in_aggregate && path.len() > 1 && path[0] == *name
            });
            if let Some((path, ..)) = columns.next() {
                return in_message(path);
            }
        }
        in_message(&id)
    }

    /// The expression of `column`, to be written inside another one: as it is, in one line. There
    /// is none when it cannot be, for a comment or for what is in a text.
    fn expression(&self, column: &Expr) -> Option<String> {
        let source = self.text(column.span);
        let mut text = String::with_capacity(source.len());
        for token in sql::tokenize(source, Dialect::Mongodb) {
            match (token.kind, &source[token.start..token.end]) {
                (TokenKind::Whitespace, _) => text.push(' '),
                (TokenKind::Comment, _) => return None,
                (_, written) if written.contains(is_hidden) => return None,
                (_, written) => text.push_str(written),
            }
        }
        Some(cut(match column.kind {
            ExprKind::Neg(_)
            | ExprKind::Add(_)
            | ExprKind::Mul(_)
            | ExprKind::Div(..)
            | ExprKind::Rem(..)
            | ExprKind::Concat(_)
            | ExprKind::Shift { .. } => format!("({text})"),
            _ => text,
        }))
    }

    /// `name` as a field of the collection, to show in a message: of each of the first ones,
    /// when there are many.
    pub(in crate::mongo::sql) fn qualified(&self, name: &Name) -> String {
        shown(&self.of_each(std::slice::from_ref(name))).unwrap_or_default()
    }

    /// The names of the documents, before any group.
    fn of_documents(&self) -> Names<'t> {
        let mut names = self;
        while let Some(grouped) = &names.grouped {
            names = &grouped.before;
        }
        names.clone()
    }
}

/// How many fields a message shows, one of each collection.
const MOST_SHOWN: usize = 3;

/// The first ones of `paths`, for a message that has them between `` ` ``: nothing when there
/// is none.
fn shown(paths: &[Vec<Name>]) -> Option<String> {
    let mut all: Vec<_> = paths
        .iter()
        .take(MOST_SHOWN)
        .map(|path| in_message(path))
        .collect();
    if paths.len() > MOST_SHOWN {
        all.push("…".into());
    }
    (!all.is_empty()).then(|| all.join("`, `"))
}

/// `path` as a person has to write it, to show in a message.
pub(super) fn in_message(path: &[Name]) -> String {
    cut(written(path).replace(is_hidden, "\u{fffd}"))
}

/// `path` as a person has to write it.
fn written(path: &[Name]) -> String {
    let names = path.iter().enumerate();
    // After a dot no word is reserved.
    let names = names.map(|(i, name)| {
        let name = name.as_str();
        let is_word = name.chars().all(|c| c.is_alphanumeric() || c == '_');
        let is_start = |c: char| c.is_alphabetic() || c == '_';
        match is_word && name.starts_with(is_start) && (i > 0 || !words::is_reserved(name)) {
            true => name.to_string(),
            false => format!("\"{}\"", name.replace('"', "\"\"")),
        }
    });
    names.collect::<Vec<_>>().join(".")
}

#[cfg(test)]
mod tests;
