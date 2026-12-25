//! The functions: what each one is in the tree, by how its arguments are read.

use crate::lang::token::{Token, TokenKind};

use super::super::ast::{Aggregate, Expr, ExprKind, Type, Unit};
use super::super::error::{SqlErrorKind, Wanted};
use super::super::literal;
use super::super::words::{self, Builtin, Call};
use super::expr::nodes;
use super::{is_word, refusal_at, span, Parsed, Parser, Refusal, Tall};

impl Parser<'_> {
    /// The function called `name`, the next token, with its arguments.
    pub(super) fn function(&mut self, name: Token) -> Parsed<Tall<Expr>> {
        // `EXISTS (SELECT …)`.
        if self.subquery_at(1) {
            self.next();
            return Err(self.refuse(Wanted::Value));
        }
        let is_reserved = words::is_reserved(self.text(name));
        if is_reserved && !self.at_any(&["LEFT", "RIGHT"]) {
            return Err(self.refuse(Wanted::Value));
        }
        self.check_word(name)?;
        self.next();
        let Some(function) = words::function(self.text(name)) else {
            return Err(self.unknown_function(name));
        };
        self.next();
        let (kind, height) = self.nested(|p| p.call(name, function))?;
        self.expect_sign(")")?;
        self.no_more()?;
        self.expr(kind, height, name.start)
    }

    /// The refusal of `name`, which is no function, with the `(` at the next
    /// token.
    fn unknown_function(&mut self, name: Token) -> Refusal {
        // A `(` on another line may be JavaScript after the `SELECT`.
        if self.starts_line(self.pos) {
            if let Some((script, true)) = self.script() {
                return script;
            }
        }
        // Of `RANK() OVER (…)`, the window is what to say.
        self.skip_parentheses();
        match self.no_more() {
            Err(window) => window,
            Ok(()) => match words::elsewhere(&format!("{}()", self.text(name))) {
                Some(other) => self.instead(other, span(name)),
                None => self.refusal(SqlErrorKind::UnknownFunction, span(name)),
            },
        }
    }

    /// Goes past the `(` at the next token and the `)` that closes it.
    fn skip_parentheses(&mut self) {
        let mut open = 0usize;
        while self.peek().is_some() {
            if self.sign_at(0, "(") {
                open += 1;
            } else if self.sign_at(0, ")") {
                open = open.saturating_sub(1);
            }
            self.next();
            if open == 0 {
                return;
            }
        }
    }

    /// Refuses an `OVER` or a `FILTER` after a function.
    fn no_more(&self) -> Parsed<()> {
        if self.at_any(&["OVER"]) && (self.sign_at(1, "(") || self.is_name(1)) {
            return Err(refusal_at(SqlErrorKind::Window, self.here()));
        }
        if let Some(filter) = self.peek().filter(|_| self.at_any(&["FILTER"])) {
            let other = words::elsewhere("FILTER").filter(|_| self.sign_at(1, "("));
            if let Some(other) = other {
                return Err(self.instead(other, span(filter)));
            }
        }
        Ok(())
    }

    /// What `function`, written `name`, is over the arguments from the next
    /// token up to the `)`, which is not read, and the levels of those.
    fn call(&mut self, name: Token, function: &Builtin) -> Parsed<(ExprKind, usize)> {
        let (least, most) = match function.call {
            Call::Plain(_, least, most) => (least, most),
            Call::Bare(_) => (0, 0),
            Call::Concat => (1, usize::MAX),
            Call::Count | Call::Aggregate(_) | Call::CastTo(_) | Call::Part(_) => (1, 1),
            Call::Cast => return self.cast(),
            Call::Extract | Call::DateTrunc => return self.call_with_unit(function.call),
            Call::Date => {
                return Ok((self.written_date(literal::timestamp)?, 0));
            }
            Call::ObjectId => {
                let id = self.written_as(literal::object_id, SqlErrorKind::ObjectId)?;
                return Ok((ExprKind::ObjectId(id), 0));
            }
            Call::Uuid => {
                let id = self.written_as(literal::uuid, SqlErrorKind::Uuid)?;
                return Ok((ExprKind::Uuid(id), 0));
            }
        };
        let is_count = matches!(function.call, Call::Count);
        if is_count && self.eat_sign("*") {
            return Ok((ExprKind::Aggregate(Aggregate::CountRows), 0));
        }
        let is_aggregate = is_count || matches!(function.call, Call::Aggregate(_));
        let distinct = is_aggregate && self.eat_word("DISTINCT");
        // What to use instead of a condition depends on what is done with it.
        let refusal = match function.name {
            "SUM" | "AVG" => SqlErrorKind::ConditionInSum,
            "COUNT" if !distinct => SqlErrorKind::ConditionInCount,
            _ => SqlErrorKind::ConditionAsValue,
        };
        let mut height = 0;
        let mut args = match self.sign_at(0, ")") {
            true => Vec::new(),
            false => nodes(self.list(|p| p.tall_value_or(refusal))?, &mut height),
        };
        if !self.sign_at(0, ")") {
            return Err(self.refuse(Wanted::Either(",", ")")));
        }
        if distinct && !is_count {
            self.next();
            let call = self.since(name.start);
            return Err(self.refusal(SqlErrorKind::DistinctAggregate, call));
        }
        if distinct && args.len() > 1 {
            self.next();
            let call = self.since(name.start);
            return Err(self.refusal(SqlErrorKind::CountDistinctMany, call));
        }
        if !(least..=most).contains(&args.len()) {
            let refused = |p| SqlErrorKind::Arguments(p, function.args);
            return Err(self.refusal(refused, span(name)));
        }
        let kind = match function.call {
            Call::Plain(function, ..) | Call::Bare(function) => ExprKind::Call(function, args),
            Call::Concat => ExprKind::Concat(args),
            _ => match args.pop().map(Box::new) {
                None => return Err(self.refuse(Wanted::Value)),
                Some(of) => match function.call {
                    Call::Aggregate(aggregate) => ExprKind::Aggregate(aggregate(of)),
                    Call::CastTo(to) => ExprKind::Cast(of, to),
                    Call::Part(unit) => ExprKind::Extract(unit, of),
                    _ if distinct => ExprKind::Aggregate(Aggregate::CountDistinct(of)),
                    _ => ExprKind::Aggregate(Aggregate::Count(of)),
                },
            },
        };
        Ok((kind, height))
    }

    /// The arguments of `CAST`: `a AS INT`.
    fn cast(&mut self) -> Parsed<(ExprKind, usize)> {
        let value = self.tall_value()?;
        self.expect_word("AS")?;
        let to = self.cast_type()?;
        Ok((ExprKind::Cast(value.node, to), value.height))
    }

    fn cast_type(&mut self) -> Parsed<Type> {
        let Some(t) = self.peek().filter(|t| is_word(*t)) else {
            return Err(self.refuse(Wanted::Word(words::TYPE_LIST)));
        };
        if self.at_any(&["BOOLEAN", "BOOL"]) {
            return Err(self.refusal(SqlErrorKind::CastBoolean, span(t)));
        }
        self.next();
        if self.sign_at(0, "(") {
            self.skip_parentheses();
            return Err(self.refusal(SqlErrorKind::CastSize, self.since(t.start)));
        }
        let name = self.text(t);
        let Some(to) = words::cast_type(name) else {
            return Err(self.refusal(SqlErrorKind::CastType, span(t)));
        };
        if name.eq_ignore_ascii_case("DOUBLE") {
            self.eat_word("PRECISION");
        }
        Ok(to)
    }

    /// The arguments of `EXTRACT` (`YEAR FROM a`) or of `DATE_TRUNC` (`'year',
    /// a`).
    fn call_with_unit(&mut self, call: Call) -> Parsed<(ExprKind, usize)> {
        let extract = matches!(call, Call::Extract);
        let (unit, list) = if extract {
            let unit = words::unit(self.word_at(0));
            // The two that databases count in different ways.
            let unit = unit.filter(|u| !matches!(u, Unit::Week | Unit::Quarter));
            (unit, words::EXTRACT_UNITS)
        } else {
            let text = self.peek().filter(|t| t.kind == TokenKind::String);
            let text = text.and_then(|t| literal::unquote(self.text(t)));
            (text.and_then(|t| words::unit(&t)), words::TRUNC_UNITS)
        };
        let Some(unit) = unit else {
            let expected = self.refuse(Wanted::Word(list));
            // Of a word that is not a unit, the units are what to say.
            let vague = matches!(
                expected.what,
                SqlErrorKind::Unexpected(..) | SqlErrorKind::ReservedName(_)
            );
            return Err(match self.peek() {
                Some(t) if vague => self.refusal(|p| SqlErrorKind::Unit(p, list), span(t)),
                _ => expected,
            });
        };
        self.next();
        match extract {
            true => self.expect_word("FROM")?,
            false => self.expect_sign(",")?,
        }
        let of = self.tall_value()?;
        let (date, height) = (of.node, of.height);
        Ok(match extract {
            true => (ExprKind::Extract(unit, date), height),
            false => (ExprKind::DateTrunc(unit, date), height),
        })
    }
}
