//! Conditions and expressions, from the operators that bind less to the ones
//! that bind more.

use crate::lang::token::{Token, TokenKind};

use super::super::ast::{Comparison, Cond, CondKind, Expr, ExprKind, Term};
use super::super::error::{SqlErrorKind, Wanted};
use super::super::literal::{self, DateFault, NumberFault};
use super::super::moment::Moment;
use super::super::words;
use super::{is_word, refusal_at, span, tall, Parsed, Parser, Tall};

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
pub(super) fn nodes(all: Vec<Tall<Expr>>, height: &mut usize) -> Vec<Expr> {
    let tallest = all.iter().map(|value| value.height).max();
    *height = tallest.unwrap_or(0).max(*height);
    all.into_iter().map(|value| *value.node).collect()
}

impl Parser<'_> {
    // Conditions.

    pub(super) fn condition(&mut self) -> Parsed<Cond> {
        let read = self.under(false, Self::or)?;
        Ok(*self.as_cond(read)?.node)
    }

    pub(super) fn tall_value(&mut self) -> Parsed<Tall<Expr>> {
        self.tall_value_or(SqlErrorKind::ConditionAsValue)
    }

    /// A value where a condition has a `refusal` of its own.
    pub(super) fn tall_value_or(
        &mut self,
        refusal: fn(String) -> SqlErrorKind,
    ) -> Parsed<Tall<Expr>> {
        match self.under(false, Self::or)? {
            Read::Cond(c) => Err(self.refusal(refusal, c.node.span)),
            read => self.as_value(read),
        }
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
    pub(super) fn expr(&self, kind: ExprKind, height: usize, start: usize) -> Parsed<Tall<Expr>> {
        let span = self.since(start);
        tall(Expr { kind, span }, height, start)
    }

    fn or(&mut self) -> Parsed<Read> {
        self.joined("OR", Self::and, CondKind::Or, |kind| match kind {
            CondKind::Or(all) => Some(all),
            _ => None,
        })
    }

    fn and(&mut self) -> Parsed<Read> {
        self.joined("AND", Self::not, CondKind::And, |kind| match kind {
            CondKind::And(all) => Some(all),
            _ => None,
        })
    }

    /// Conditions read by `read` with `word` between them, or what `read` finds
    /// when there is no `word`. The `parts` of one that is such a `list` go
    /// in it: `(a AND b) AND c` is `a AND b AND c`.
    fn joined(
        &mut self,
        word: &str,
        read: fn(&mut Self) -> Parsed<Read>,
        list: fn(Vec<Cond>) -> CondKind,
        parts: fn(&mut CondKind) -> Option<&mut Vec<Cond>>,
    ) -> Parsed<Read> {
        let start = self.here();
        let mut next = read(self)?;
        if !self.at_any(&[word]) {
            return Ok(next);
        }
        let (mut all, mut height) = (Vec::new(), 0);
        loop {
            let mut cond = self.as_cond(next)?;
            if let Some(inside) = parts(&mut cond.node.kind) {
                all.append(inside);
                height = height.max(cond.height - 1);
            } else {
                all.push(*cond.node);
                height = height.max(cond.height);
            }
            if !self.eat_word(word) {
                return self.cond(list(all), height, start).map(Read::Cond);
            }
            next = read(self)?;
        }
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
        self.cond(CondKind::Not(cond.node), cond.height, start)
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
        let (left, mut negated) = (*left.node, negated);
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
                let is_null = |side: &Expr| side.kind == ExprKind::Null;
                // One limit alone may still say that `NOT BETWEEN` holds.
                if !is_null(&left) && is_null(&low) != is_null(&high) {
                    return Err(self.refusal(SqlErrorKind::NullLimit, self.since(start)));
                }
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
        Ok(*value.node)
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
        let start = self.here();
        self.expect_sign("(")?;
        if self.eat_sign(")") {
            return Err(self.refusal(SqlErrorKind::EmptyList, self.since(start)));
        }
        let all = self.list(|p| p.nested(Self::tall_value))?;
        // `NOT (a NOT IN (1, NULL))` is the same as `a IN (1, NULL)`.
        let has_to_be_false = negated != self.negated;
        let null = all.iter().find(|v| v.node.kind == ExprKind::Null);
        if let Some(null) = null.filter(|_| has_to_be_false) {
            return Err(refusal_at(SqlErrorKind::NullInNotIn, null.node.span.start));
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
            return Err(refusal_at(SqlErrorKind::Escape, self.here()));
        }
        Ok(pattern)
    }

    // Expressions.

    /// `a || b`. It binds less than `+`, as in PostgreSQL: `'n: ' || a + 1`.
    fn concat(&mut self) -> Parsed<Read> {
        let mut read = self.sum()?;
        while self.sign_at(0, "||") {
            let left = self.as_value(read)?;
            self.next();
            let right = self.sum()?;
            let right = self.as_value(right)?;
            read = self.extended(left, right, ExprKind::Concat, |kind| match kind {
                ExprKind::Concat(all) => Some(all),
                _ => None,
            })?;
        }
        Ok(read)
    }

    fn sum(&mut self) -> Parsed<Read> {
        let mut read = self.product()?;
        loop {
            let back = self.sign_at(0, "-");
            if !back && !self.sign_at(0, "+") {
                return Ok(read);
            }
            let left = self.as_value(read)?;
            self.next();
            if self.at_interval() {
                read = Read::Value(self.shift(left, back)?);
                continue;
            }
            let right = self.product()?;
            let right = self.as_value(right)?;
            read = self.added(left, right, back)?;
        }
    }

    /// `left + right`, or `left - right` when `back`.
    fn added(&self, left: Tall<Expr>, right: Tall<Expr>, back: bool) -> Parsed<Read> {
        let right_height = right.height;
        let term = match back {
            true => Term::Minus(*right.node),
            false => Term::Plus(*right.node),
        };
        let part = (term, right_height);
        self.with_part(left, part, Term::Plus, ExprKind::Add, |kind| match kind {
            ExprKind::Add(all) => Some(all),
            _ => None,
        })
    }

    fn product(&mut self) -> Parsed<Read> {
        let mut read = self.unary()?;
        loop {
            let sign = ["*", "/", "%"].into_iter().find(|s| self.sign_at(0, s));
            let Some(sign) = sign else {
                return Ok(read);
            };
            let left = self.as_value(read)?;
            self.next();
            let right = self.unary()?;
            let right = self.as_value(right)?;
            read = match sign {
                "*" => self.extended(left, right, ExprKind::Mul, |kind| match kind {
                    ExprKind::Mul(all) => Some(all),
                    _ => None,
                }),
                "/" => self.binary(left, right, ExprKind::Div),
                _ => self.binary(left, right, ExprKind::Rem),
            }?;
        }
    }

    fn binary(
        &self,
        left: Tall<Expr>,
        right: Tall<Expr>,
        kind: fn(Box<Expr>, Box<Expr>) -> ExprKind,
    ) -> Parsed<Read> {
        let height = left.height.max(right.height);
        let start = left.node.span.start;
        self.expr(kind(left.node, right.node), height, start)
            .map(Read::Value)
    }

    /// `left` and `right` in one list of the `kind`, as
    /// [`with_part`](Self::with_part) does.
    fn extended(
        &self,
        left: Tall<Expr>,
        right: Tall<Expr>,
        kind: fn(Vec<Expr>) -> ExprKind,
        parts: fn(&mut ExprKind) -> Option<&mut Vec<Expr>>,
    ) -> Parsed<Read> {
        self.with_part(left, (*right.node, right.height), |e| e, kind, parts)
    }

    /// One more part, with its levels, after `left`: in the list that `left` is
    /// when it has `parts` of the same `kind`, else in a list of the two. What is
    /// at the left goes first anyway, so `(a + b) + c` is `a + b + c`.
    fn with_part<T>(
        &self,
        left: Tall<Expr>,
        (part, part_height): (T, usize),
        first: fn(Expr) -> T,
        kind: fn(Vec<T>) -> ExprKind,
        parts: fn(&mut ExprKind) -> Option<&mut Vec<T>>,
    ) -> Parsed<Read> {
        let (start, mut height) = (left.node.span.start, left.height);
        let mut left = left.node;
        let mut all = if let Some(all) = parts(&mut left.kind) {
            height -= 1;
            std::mem::take(all)
        } else {
            vec![first(*left)]
        };
        all.push(part);
        self.expr(kind(all), height.max(part_height), start)
            .map(Read::Value)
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
            date: date.node,
            back,
            count,
            unit,
        };
        self.expr(kind, date.height, start)
    }

    fn unary(&mut self) -> Parsed<Read> {
        let start = self.here();
        let mut is_value = false;
        while self.eat_sign("+") {
            is_value = true;
        }
        if !self.eat_sign("-") {
            let read = self.primary()?;
            if !is_value {
                return Ok(read);
            }
            let mut value = self.as_value(read)?;
            value.node.span = self.since(start);
            return Ok(Read::Value(value));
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
            _ => (ExprKind::Neg(of.node), of.height),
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
        if self.at_any(&["CASE"]) {
            return self.nested(Self::case);
        }
        match self.peek().filter(|t| is_word(*t) && self.sign_at(1, "(")) {
            Some(name) => self.function(name),
            None => self.leaf(start),
        }
    }

    /// A value with no other inside it.
    fn leaf(&mut self, start: usize) -> Parsed<Tall<Expr>> {
        let Some(t) = self.peek() else {
            return Err(self.refuse(Wanted::Value));
        };
        let is_text = |t: Token| t.kind == TokenKind::String;
        let before_text = self.peek_at(1).is_some_and(is_text);
        let is_path = self.sign_at(1, ".");
        let word = self.word_at(0);
        if let Some(function) = words::bare_function(word).filter(|_| !is_path) {
            self.next();
            return self.expr(ExprKind::Call(function, Vec::new()), 0, start);
        }
        let kind = match word.to_ascii_uppercase().as_str() {
            _ if t.kind == TokenKind::Number => self.number(t, false)?,
            _ if is_text(t) => {
                let text = self.written()?;
                return self.expr(ExprKind::Text(text), 0, start);
            }
            "NULL" => ExprKind::Null,
            "TRUE" => ExprKind::Bool(true),
            "FALSE" => ExprKind::Bool(false),
            word @ ("DATE" | "TIMESTAMP") if before_text => {
                self.next();
                let kind = self.written_date(match word {
                    "DATE" => literal::date,
                    _ => literal::timestamp,
                })?;
                return self.expr(kind, 0, start);
            }
            "INTERVAL" if self.at_interval() => {
                self.pos += 2;
                return Err(self.refusal(SqlErrorKind::Interval, self.since(start)));
            }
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
    pub(super) fn written_as<T>(
        &mut self,
        read: fn(&str) -> Option<T>,
        refusal: fn(String) -> SqlErrorKind,
    ) -> Parsed<T> {
        let start = self.here();
        let text = self.written()?;
        read(&text).ok_or_else(|| self.refusal(refusal, self.since(start)))
    }

    /// The date that `read` finds in the text of the next token.
    pub(super) fn written_date(
        &mut self,
        read: fn(&str) -> Result<Moment, DateFault>,
    ) -> Parsed<ExprKind> {
        let start = self.here();
        let text = self.written()?;
        read(&text).map(ExprKind::Date).map_err(|fault| {
            let what = match fault {
                DateFault::Form => SqlErrorKind::Date,
                DateFault::Year => SqlErrorKind::DateYear,
                DateFault::Precision => SqlErrorKind::DatePrecision,
            };
            self.refusal(what, self.since(start))
        })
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
        let of = of.node;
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
            branches.push((*when.node, *then.node));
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
            otherwise = Some(value.node);
        }
        self.expect_word("END")?;
        Ok(otherwise)
    }
}
