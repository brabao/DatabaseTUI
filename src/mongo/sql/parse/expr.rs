//! Conditions and expressions, from the operators that bind less to the ones
//! that bind more.

use crate::lang::token::{Token, TokenKind};

use super::super::ast::{
    Aggregate, Comparison, Cond, CondKind, Expr, ExprKind, Function, Type, Unit, MAX_DEPTH,
};
use super::super::error::{SqlError, SqlErrorKind, Wanted};
use super::super::literal::{self, NumberFault};
use super::super::words::{self, Builtin, Call};
use super::{is_word, span, tall, Parsed, Parser, Tall};

/// An expression or a condition: which one is known only after it was read, as
/// in `(a + 1) * 2 > b` and `(a = 1 OR b = 2)`.
pub(super) enum Read {
    Value(Tall<Expr>),
    Cond(Tall<Cond>),
}

/// What a value is tested with, by the words that start it.
#[derive(Clone, Copy)]
enum Test {
    Compare(Comparison),
    Is,
    In,
    Between,
    Like { ignore_case: bool },
}

/// The nodes of `all`. `height` grows to their levels.
fn nodes(all: Vec<Tall<Expr>>, height: &mut usize) -> Vec<Expr> {
    let tallest = all.iter().map(|value| value.height).max();
    *height = tallest.unwrap_or(0).max(*height);
    all.into_iter().map(|value| value.node).collect()
}

impl Parser<'_> {
    // Conditions.

    pub(super) fn condition(&mut self) -> Parsed<Cond> {
        let read = self.under(false, Self::or)?;
        Ok(self.as_cond(read)?.node)
    }

    pub(super) fn tall_value(&mut self) -> Parsed<Tall<Expr>> {
        let read = self.under(false, Self::or)?;
        self.as_value(read)
    }

    /// Reads with `read` what is `negated`, or not, by the `NOT`s around it.
    fn under<T>(&mut self, negated: bool, read: fn(&mut Self) -> Parsed<T>) -> Parsed<T> {
        let before = std::mem::replace(&mut self.negated, negated);
        let out = read(self);
        self.negated = before;
        out
    }

    fn as_value(&self, read: Read) -> Parsed<Tall<Expr>> {
        match read {
            Read::Value(value) => Ok(value),
            Read::Cond(c) => Err(self.refusal(SqlErrorKind::ConditionAsValue, c.node.span)),
        }
    }

    fn as_cond(&self, read: Read) -> Parsed<Tall<Cond>> {
        let value = match read {
            Read::Cond(cond) => return Ok(cond),
            Read::Value(value) => value,
        };
        let ends = self.peek().is_none()
            || self.sign_at(0, ")")
            || self.sign_at(0, ";")
            || words::is_reserved(self.word_at(0));
        match ends {
            true => Err(self.refusal(SqlErrorKind::ValueAsCondition, value.node.span)),
            // What comes after the value is what is wrong: `a REGEXP 'x'`.
            false => Err(self.refuse(Wanted::Comparison)),
        }
    }

    /// The condition `kind`, from `start` to the last token read, over parts of
    /// at most `height` levels.
    fn cond(&self, kind: CondKind, height: usize, start: usize) -> Parsed<Tall<Cond>> {
        let span = self.since(start);
        tall(Cond { kind, span }, height, start)
    }

    /// The expression `kind`, likewise.
    fn expr(&self, kind: ExprKind, height: usize, start: usize) -> Parsed<Tall<Expr>> {
        let span = self.since(start);
        tall(Expr { kind, span }, height, start)
    }

    fn or(&mut self) -> Parsed<Read> {
        self.joined("OR", Self::and, CondKind::Or)
    }

    fn and(&mut self) -> Parsed<Read> {
        self.joined("AND", Self::not, CondKind::And)
    }

    /// Conditions read by `read` with `word` between them, or what `read` finds
    /// when there is no `word`.
    fn joined(
        &mut self,
        word: &str,
        read: fn(&mut Self) -> Parsed<Read>,
        kind: fn(Vec<Cond>) -> CondKind,
    ) -> Parsed<Read> {
        let first = read(self)?;
        if !self.at_any(&[word]) {
            return Ok(first);
        }
        let first = self.as_cond(first)?;
        let start = first.node.span.start;
        let (mut all, mut height) = (vec![first.node], first.height);
        while self.eat_word(word) {
            let next = read(self)?;
            let next = self.as_cond(next)?;
            all.push(next.node);
            height = height.max(next.height);
        }
        self.cond(kind(all), height, start).map(Read::Cond)
    }

    fn not(&mut self) -> Parsed<Read> {
        let start = self.here();
        if !self.eat_word("NOT") {
            return self.comparison();
        }
        let negated = !self.negated;
        let read = self.nested(|p| p.under(negated, Self::not))?;
        let cond = self.as_cond(read)?;
        self.negation(cond, start).map(Read::Cond)
    }

    fn negation(&self, cond: Tall<Cond>, start: usize) -> Parsed<Tall<Cond>> {
        self.cond(CondKind::Not(Box::new(cond.node)), cond.height, start)
    }

    fn comparison(&mut self) -> Parsed<Read> {
        let mut read = self.concat()?;
        // The second of `a = b = c` finds a condition on its left.
        while let Some(test) = self.test_at(0) {
            let left = self.as_value(read)?;
            read = Read::Cond(self.tested(left, test, false)?);
        }
        if !self.at_any(&["NOT"]) {
            return Ok(read);
        }
        let left = self.as_value(read)?;
        let test = self.test_at(1);
        self.next();
        match test {
            Some(test @ (Test::In | Test::Between | Test::Like { .. })) => {
                self.tested(left, test, true).map(Read::Cond)
            }
            _ => Err(self.refuse(Wanted::Either("IN", "LIKE"))),
        }
    }

    /// The test that the token `ahead` starts.
    fn test_at(&self, ahead: usize) -> Option<Test> {
        let t = self.peek_at(ahead)?;
        Some(match self.text(t).to_ascii_uppercase().as_str() {
            "=" => Test::Compare(Comparison::Equal),
            "<>" | "!=" => Test::Compare(Comparison::NotEqual),
            "<" => Test::Compare(Comparison::Less),
            "<=" => Test::Compare(Comparison::LessOrEqual),
            ">" => Test::Compare(Comparison::Greater),
            ">=" => Test::Compare(Comparison::GreaterOrEqual),
            "IS" => Test::Is,
            "IN" => Test::In,
            "BETWEEN" => Test::Between,
            "LIKE" => Test::Like { ignore_case: false },
            "ILIKE" => Test::Like { ignore_case: true },
            _ => return None,
        })
    }

    /// The condition of `test`, which the next token starts, on `left`; the
    /// opposite of it when `negated`.
    fn tested(&mut self, left: Tall<Expr>, test: Test, negated: bool) -> Parsed<Tall<Cond>> {
        let (start, mut height) = (left.node.span.start, left.height);
        let (left, mut negated) = (left.node, negated);
        let operator = self.here();
        self.next();
        let kind = match test {
            Test::Compare(comparison) => {
                let right = self.operand(&mut height)?;
                self.no_null(start, [&left, &right])?;
                CondKind::Compare(left, comparison, right)
            }
            Test::Is => {
                negated = self.eat_word("NOT");
                if self.eat_word("TRUE") || self.eat_word("FALSE") {
                    return Err(self.refusal(SqlErrorKind::IsTruth, self.since(operator)));
                }
                self.expect_word("NULL")?;
                CondKind::IsNull(left)
            }
            Test::Between => {
                let low = self.operand(&mut height)?;
                self.expect_word("AND")?;
                let high = self.operand(&mut height)?;
                self.no_null(start, [&left, &low, &high])?;
                CondKind::Between {
                    of: left,
                    low,
                    high,
                }
            }
            Test::In => {
                let list = self.in_list(negated, &mut height)?;
                self.no_null(start, [&left])?;
                CondKind::In(left, list)
            }
            Test::Like { ignore_case } => {
                let pattern = self.pattern()?;
                self.no_null(start, [&left])?;
                CondKind::Like {
                    of: left,
                    pattern,
                    ignore_case,
                }
            }
        };
        let cond = self.cond(kind, height, start)?;
        match negated {
            true => self.negation(cond, start),
            false => Ok(cond),
        }
    }

    /// A side of a comparison. `height` grows to its levels.
    fn operand(&mut self, height: &mut usize) -> Parsed<Expr> {
        let read = self.concat()?;
        let value = self.as_value(read)?;
        *height = value.height.max(*height);
        Ok(value.node)
    }

    /// Refuses the comparison from `start` to the last token read when one of
    /// its `sides` is a written `NULL`.
    fn no_null<const N: usize>(&self, start: usize, sides: [&Expr; N]) -> Parsed<()> {
        match sides.iter().any(|side| side.kind == ExprKind::Null) {
            true => Err(self.refusal(SqlErrorKind::NullComparison, self.since(start))),
            false => Ok(()),
        }
    }

    /// The list of an `IN`, or of a `NOT IN` when `negated`. `height` grows to
    /// the levels of its values.
    fn in_list(&mut self, negated: bool, height: &mut usize) -> Parsed<Vec<Expr>> {
        if self.subquery_at(0) {
            return Err(self.refuse(Wanted::Value));
        }
        self.expect_sign("(")?;
        let all = self.list(|p| p.nested(Self::tall_value))?;
        // `NOT (a NOT IN (1, NULL))` is the same as `a IN (1, NULL)`.
        let has_to_be_false = negated != self.negated;
        let null = all.iter().find(|v| v.node.kind == ExprKind::Null);
        if let Some(null) = null.filter(|_| has_to_be_false) {
            let (what, at) = (SqlErrorKind::NullInNotIn, null.node.span.start);
            return Err(SqlError { what, at });
        }
        if !self.eat_sign(")") {
            return Err(self.refuse(Wanted::Either(",", ")")));
        }
        Ok(nodes(all, height))
    }

    /// The pattern of a `LIKE`.
    fn pattern(&mut self) -> Parsed<String> {
        let read = self.operand(&mut 0)?;
        let ExprKind::Text(pattern) = read.kind else {
            return Err(self.refusal(SqlErrorKind::LikePattern, read.span));
        };
        if self.at_any(&["ESCAPE"]) {
            let (what, at) = (SqlErrorKind::Escape, self.here());
            return Err(SqlError { what, at });
        }
        Ok(pattern)
    }

    // Expressions.

    /// `a || b`. It binds less than `+`, as in PostgreSQL: `'n: ' || a + 1`.
    fn concat(&mut self) -> Parsed<Read> {
        let mut read = self.sum()?;
        let mut open = false;
        while self.sign_at(0, "||") {
            let left = self.as_value(read)?;
            self.next();
            let right = self.sum()?;
            let right = self.as_value(right)?;
            read = Read::Value(self.extended(left, right, open, ExprKind::Concat)?);
            open = true;
        }
        Ok(read)
    }

    fn sum(&mut self) -> Parsed<Read> {
        let mut read = self.product()?;
        let mut open = false;
        loop {
            let back = self.sign_at(0, "-");
            if !back && !self.sign_at(0, "+") {
                return Ok(read);
            }
            let left = self.as_value(read)?;
            self.next();
            let node = if self.at_interval() {
                self.shift(left, back)?
            } else {
                let right = self.product()?;
                let right = self.as_value(right)?;
                match back {
                    true => self.binary(left, right, ExprKind::Sub)?,
                    false => self.extended(left, right, open, ExprKind::Add)?,
                }
            };
            open = matches!(node.node.kind, ExprKind::Add(_));
            read = Read::Value(node);
        }
    }

    fn product(&mut self) -> Parsed<Read> {
        let mut read = self.unary()?;
        let mut open = false;
        loop {
            let sign = ["*", "/", "%"].into_iter().find(|s| self.sign_at(0, s));
            let Some(sign) = sign else {
                return Ok(read);
            };
            let left = self.as_value(read)?;
            self.next();
            let right = self.unary()?;
            let right = self.as_value(right)?;
            read = Read::Value(match sign {
                "*" => self.extended(left, right, open, ExprKind::Mul)?,
                "/" => self.binary(left, right, ExprKind::Div)?,
                _ => self.binary(left, right, ExprKind::Rem)?,
            });
            open = sign == "*";
        }
    }

    fn binary(
        &self,
        left: Tall<Expr>,
        right: Tall<Expr>,
        kind: fn(Box<Expr>, Box<Expr>) -> ExprKind,
    ) -> Parsed<Tall<Expr>> {
        let height = left.height.max(right.height);
        let start = left.node.span.start;
        self.expr(
            kind(Box::new(left.node), Box::new(right.node)),
            height,
            start,
        )
    }

    /// `right` as one part more of the list `left`, when it is one still being
    /// read (`open`), else a list of the two.
    fn extended(
        &self,
        mut left: Tall<Expr>,
        right: Tall<Expr>,
        open: bool,
        kind: fn(Vec<Expr>) -> ExprKind,
    ) -> Parsed<Tall<Expr>> {
        let start = left.node.span.start;
        let list = match &mut left.node.kind {
            ExprKind::Add(all) | ExprKind::Mul(all) | ExprKind::Concat(all) if open => all,
            _ => {
                let height = left.height.max(right.height);
                return self.expr(kind(vec![left.node, right.node]), height, start);
            }
        };
        if right.height >= MAX_DEPTH {
            let (what, at) = (SqlErrorKind::TooDeep, right.node.span.start);
            return Err(SqlError { what, at });
        }
        list.push(right.node);
        left.height = left.height.max(right.height + 1);
        left.node.span = self.since(start);
        Ok(left)
    }

    /// Whether the next tokens are an interval: `interval` alone is a name. One
    /// with a `-` is not accepted, and `interval - 7 day` is taken for it.
    fn at_interval(&self) -> bool {
        let is_amount = |t: Token| matches!(t.kind, TokenKind::String | TokenKind::Number);
        let amount_at = |ahead: usize| self.peek_at(ahead).is_some_and(is_amount);
        let is_negative = self.sign_at(1, "-") && literal::unit(self.word_at(3)).is_some();
        self.at_any(&["INTERVAL"]) && (amount_at(1) || is_negative && amount_at(2))
    }

    /// `date` and the interval at the next token: before it when `back`.
    fn shift(&mut self, date: Tall<Expr>, back: bool) -> Parsed<Tall<Expr>> {
        let interval = self.here();
        self.next();
        let amount = match self.peek() {
            Some(t) if self.sign_at(0, "-") => {
                self.pos += 2;
                self.text(t).to_string()
            }
            Some(t) if t.kind == TokenKind::Number => {
                self.next();
                self.text(t).to_string()
            }
            _ => self.written()?,
        };
        let refusal = self.refusal(SqlErrorKind::Interval, self.since(interval));
        // `'7 days'`; or `7 DAY`, with the number between quotes or not.
        let whole = literal::interval(&amount);
        let unit = literal::unit(self.word_at(0));
        let Some((count, unit)) = whole.or(literal::count(&amount).zip(unit)) else {
            return Err(refusal);
        };
        self.pos += usize::from(whole.is_none());
        let start = date.node.span.start;
        let kind = ExprKind::Shift {
            date: Box::new(date.node),
            back,
            count,
            unit,
        };
        self.expr(kind, date.height, start)
    }

    fn unary(&mut self) -> Parsed<Read> {
        let start = self.here();
        if !self.eat_sign("-") {
            return self.primary();
        }
        // The sign is read with the number: the smallest one has no opposite.
        if let Some(t) = self.peek().filter(|t| t.kind == TokenKind::Number) {
            let kind = self.number(t, true)?;
            self.next();
            return self.expr(kind, 0, start).map(Read::Value);
        }
        let read = self.nested(Self::unary)?;
        let of = self.as_value(read)?;
        let (kind, height) = match of.node.kind {
            ExprKind::Int(n) if n != i64::MIN => (ExprKind::Int(-n), 0),
            ExprKind::Double(n) => (ExprKind::Double(-n), 0),
            _ => (ExprKind::Neg(Box::new(of.node)), of.height),
        };
        self.expr(kind, height, start).map(Read::Value)
    }

    fn number(&self, t: Token, negative: bool) -> Parsed<ExprKind> {
        literal::number(self.text(t), negative).map_err(|fault| match fault {
            NumberFault::Form => self.refusal(SqlErrorKind::Number, span(t)),
            NumberFault::Size => self.refusal(SqlErrorKind::NumberSize, span(t)),
        })
    }

    fn primary(&mut self) -> Parsed<Read> {
        let start = self.here();
        if self.sign_at(0, "(") && !self.subquery_at(0) {
            self.next();
            let mut read = self.nested(Self::or)?;
            self.expect_sign(")")?;
            let whole = self.since(start);
            match &mut read {
                Read::Value(value) => value.node.span = whole,
                Read::Cond(cond) => cond.node.span = whole,
            }
            return Ok(read);
        }
        self.atom(start).map(Read::Value)
    }

    /// A value with no operator around it, which starts at `start`.
    fn atom(&mut self, start: usize) -> Parsed<Tall<Expr>> {
        let Some(t) = self.peek() else {
            return Err(self.refuse(Wanted::Value));
        };
        let opens = self.sign_at(1, "(");
        let is_text = |t: Token| t.kind == TokenKind::String;
        let before_text = self.peek_at(1).is_some_and(is_text);
        let kind = match self.word_at(0).to_ascii_uppercase().as_str() {
            _ if t.kind == TokenKind::Number => self.number(t, false)?,
            _ if t.kind == TokenKind::String => {
                let text = self.written()?;
                return self.expr(ExprKind::Text(text), 0, start);
            }
            "NULL" => ExprKind::Null,
            "TRUE" => ExprKind::Bool(true),
            "FALSE" => ExprKind::Bool(false),
            "CURRENT_DATE" if !opens && !self.sign_at(1, ".") => {
                ExprKind::Call(Function::CurrentDate, Vec::new())
            }
            "CURRENT_TIMESTAMP" if !opens && !self.sign_at(1, ".") => {
                ExprKind::Call(Function::Now, Vec::new())
            }
            word @ ("DATE" | "TIMESTAMP") if before_text => {
                self.next();
                let read = match word {
                    "DATE" => literal::date,
                    _ => literal::timestamp,
                };
                let date = self.written_as(read, SqlErrorKind::Date)?;
                return self.expr(ExprKind::Date(date), 0, start);
            }
            "CASE" => return self.nested(Self::case),
            "INTERVAL" if self.at_interval() => {
                self.pos += 2;
                return Err(self.refusal(SqlErrorKind::Interval, self.since(start)));
            }
            _ if is_word(t) && opens => return self.function(t),
            _ => {
                let path = self.path()?;
                return self.expr(ExprKind::Field(path), 0, start);
            }
        };
        self.next();
        self.expr(kind, 0, start)
    }

    /// The text of the next token, between `'`.
    fn written(&mut self) -> Parsed<String> {
        let Some(t) = self.peek().filter(|t| t.kind == TokenKind::String) else {
            return Err(self.refuse(Wanted::Text));
        };
        let Some(text) = literal::unquote(self.text(t)) else {
            return Err(self.refusal(SqlErrorKind::UnclosedText, span(t)));
        };
        self.next();
        Ok(text)
    }

    /// The value that `read` finds in the text of the next token; `refusal` is
    /// for when it finds none.
    fn written_as<T>(
        &mut self,
        read: fn(&str) -> Option<T>,
        refusal: fn(String) -> SqlErrorKind,
    ) -> Parsed<T> {
        let start = self.here();
        let text = self.written()?;
        read(&text).ok_or_else(|| self.refusal(refusal, self.since(start)))
    }

    fn case(&mut self) -> Parsed<Tall<Expr>> {
        let start = self.here();
        self.next();
        let mut height = 0;
        if self.at_any(&["WHEN"]) {
            let branches = self.branches(&mut height, |p| {
                let read = p.under(false, Self::or)?;
                p.as_cond(read)
            })?;
            let otherwise = self.otherwise(&mut height)?;
            let kind = ExprKind::Case {
                branches,
                otherwise,
            };
            return self.expr(kind, height, start);
        }
        let of = self.tall_value()?;
        height = of.height;
        let of = Box::new(of.node);
        let branches = self.branches(&mut height, |p| {
            let value = p.tall_value()?;
            p.no_null(value.node.span.start, [&of, &value.node])?;
            Ok(value)
        })?;
        let otherwise = self.otherwise(&mut height)?;
        let kind = ExprKind::CaseOf {
            of,
            branches,
            otherwise,
        };
        self.expr(kind, height, start)
    }

    /// The branches of a `CASE`, one or more, with what is after each `WHEN`
    /// read by `when`. `height` grows to their levels.
    fn branches<T>(
        &mut self,
        height: &mut usize,
        when: impl Fn(&mut Self) -> Parsed<Tall<T>>,
    ) -> Parsed<Vec<(T, Expr)>> {
        let mut branches = Vec::new();
        self.expect_word("WHEN")?;
        loop {
            let when = when(self)?;
            self.expect_word("THEN")?;
            let then = self.tall_value()?;
            *height = when.height.max(then.height).max(*height);
            branches.push((when.node, then.node));
            if !self.eat_word("WHEN") {
                return Ok(branches);
            }
        }
    }

    /// The end of a `CASE`, with the value after `ELSE`. `height` grows to its
    /// levels.
    fn otherwise(&mut self, height: &mut usize) -> Parsed<Option<Box<Expr>>> {
        let mut otherwise = None;
        if self.eat_word("ELSE") {
            let value = self.tall_value()?;
            *height = value.height.max(*height);
            otherwise = Some(Box::new(value.node));
        }
        self.expect_word("END")?;
        Ok(otherwise)
    }

    // Functions.

    /// The function called `name`, the next token, with its arguments.
    fn function(&mut self, name: Token) -> Parsed<Tall<Expr>> {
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
            // Of `RANK() OVER (…)`, the window is what to say.
            self.skip_parentheses();
            self.no_window()?;
            return Err(self.refusal(SqlErrorKind::UnknownFunction, span(name)));
        };
        self.next();
        let (kind, height) = self.nested(|p| p.call(name, function))?;
        self.expect_sign(")")?;
        self.no_window()?;
        self.expr(kind, height, name.start)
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

    /// Refuses an `OVER` after a function.
    fn no_window(&self) -> Parsed<()> {
        if self.at_any(&["OVER"]) && (self.sign_at(1, "(") || self.is_name(1)) {
            let (what, at) = (SqlErrorKind::Window, self.here());
            return Err(SqlError { what, at });
        }
        Ok(())
    }

    /// What `function`, written `name`, is over the arguments from the next
    /// token up to the `)`, which is not read, and the levels of those.
    fn call(&mut self, name: Token, function: &Builtin) -> Parsed<(ExprKind, usize)> {
        let (least, most) = match function.call {
            Call::Plain(_, least, most) => (least, most),
            Call::Concat => (1, usize::MAX),
            Call::Count | Call::Aggregate(_) | Call::CastTo(_) | Call::Part(_) => (1, 1),
            Call::Cast => return self.cast(),
            Call::Extract | Call::DateTrunc => return self.call_with_unit(function.call),
            Call::Date => {
                let date = self.written_as(literal::timestamp, SqlErrorKind::Date)?;
                return Ok((ExprKind::Date(date), 0));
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
        let mut height = 0;
        let mut args = match self.sign_at(0, ")") {
            true => Vec::new(),
            false => nodes(self.list(Self::tall_value)?, &mut height),
        };
        if !self.sign_at(0, ")") {
            return Err(self.refuse(Wanted::Either(",", ")")));
        }
        if distinct && !is_count {
            self.next();
            let call = self.since(name.start);
            return Err(self.refusal(SqlErrorKind::DistinctAggregate, call));
        }
        if !(least..=most).contains(&args.len()) {
            let refused = |p| SqlErrorKind::Arguments(p, function.args);
            return Err(self.refusal(refused, span(name)));
        }
        let kind = match function.call {
            Call::Plain(function, ..) => ExprKind::Call(function, args),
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
        Ok((ExprKind::Cast(Box::new(value.node), to), value.height))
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
        let (date, height) = (Box::new(of.node), of.height);
        Ok(match extract {
            true => (ExprKind::Extract(unit, date), height),
            false => (ExprKind::DateTrunc(unit, date), height),
        })
    }
}
