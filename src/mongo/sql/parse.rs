//! Reads a `SELECT` into its [tree](super::ast).
//!
//! A recursive descent over the tokens of the SQL lexer: the clauses and the
//! names here, conditions and expressions in [`expr`], and in [`refuse`] what
//! to say of a token that does not fit. The kind of a token is only a hint:
//! what a number, a word or a quoted text is comes from its characters.
//!
//! No text overflows the stack. Whatever recurses goes through
//! [`Parser::nested`], and every node of the tree through [`tall`]; both stop
//! at [`MAX_DEPTH`] levels. `a + b + c…`, and the same with `*`, `||`, `AND`
//! and `OR`, is one level however long it is.

use crate::lang::token::{Token, TokenKind};
use crate::sql::{self, Dialect};

use super::ast::{
    Alias, At, Cond, Expr, Item, Join, JoinKind, Name, Order, Select, Source, Span, MAX_DEPTH,
};
use super::error::{is_hidden, part, SqlError, SqlErrorKind, Wanted};
use super::{literal, skip_comments, words};

mod expr;
#[cfg(test)]
mod refusal_tests;
mod refuse;
#[cfg(test)]
mod tests;

/// Reads `statement`, one statement as
/// [`split_statements`](crate::mongo::split_statements) gives it: comments may
/// come before it, and one `;` after it.
pub(crate) fn parse(statement: &str) -> Result<Select, SqlError> {
    Parser::new(statement).select()
}

type Parsed<T> = Result<T, SqlError>;

struct Parser<'s> {
    src: &'s str,
    /// The tokens, without blanks and comments.
    tokens: Vec<Token>,
    /// The index of the next one.
    pos: usize,
    /// Where a comment that does not end starts.
    open_comment: Option<usize>,
    /// How many calls of [`Parser::nested`] are open.
    level: usize,
    /// Whether the condition being read is under an odd number of `NOT`.
    negated: bool,
}

/// A node and how many levels it has.
struct Tall<T> {
    node: T,
    height: usize,
}

/// The `node` at byte `at`, over others of at most `height` levels, when it is
/// not too deep.
fn tall<T>(node: T, height: usize, at: usize) -> Parsed<Tall<T>> {
    if height >= MAX_DEPTH {
        let what = SqlErrorKind::TooDeep;
        return Err(SqlError { what, at });
    }
    let height = height + 1;
    Ok(Tall { node, height })
}

/// Whether `t` is a word with no quotes.
fn is_word(t: Token) -> bool {
    matches!(t.kind, TokenKind::Identifier | TokenKind::Keyword)
}

fn span(t: Token) -> Span {
    Span {
        start: t.start,
        end: t.end,
    }
}

impl<'s> Parser<'s> {
    fn new(src: &'s str) -> Self {
        // The ones before the statement may be of JavaScript.
        let code = skip_comments(src);
        let base = src.len() - code.len();
        let mut tokens = sql::tokenize(code, Dialect::Mongodb);
        for t in &mut tokens {
            t.start += base;
            t.end += base;
        }
        let open_comment = tokens.last().filter(|t| {
            let text = &src[t.start..t.end];
            let is_open = text.len() < 4 || !text.ends_with("*/");
            t.kind == TokenKind::Comment && text.starts_with("/*") && is_open
        });
        let open_comment = open_comment.map(|t| t.start);
        tokens.retain(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment));
        Parser {
            src,
            tokens,
            pos: 0,
            open_comment,
            level: 0,
            negated: false,
        }
    }

    // The tokens.

    /// The token `ahead` of the next one.
    fn peek_at(&self, ahead: usize) -> Option<Token> {
        self.tokens.get(self.pos + ahead).copied()
    }

    fn peek(&self) -> Option<Token> {
        self.peek_at(0)
    }

    fn text(&self, t: Token) -> &'s str {
        &self.src[t.start..t.end]
    }

    /// The token `ahead` when it is a word with no quotes, else an empty text.
    fn word_at(&self, ahead: usize) -> &'s str {
        let word = self.peek_at(ahead).filter(|t| is_word(*t));
        word.map_or("", |t| self.text(t))
    }

    /// Whether the next token is one of `words`, in any case.
    fn at_any(&self, words: &[&str]) -> bool {
        let next = self.word_at(0);
        words.iter().any(|w| w.eq_ignore_ascii_case(next))
    }

    /// Whether the token `ahead` is the sign `sign`.
    fn sign_at(&self, ahead: usize, sign: &str) -> bool {
        use TokenKind::{Operator, Punct, Semicolon};
        self.peek_at(ahead)
            .is_some_and(|t| matches!(t.kind, Punct | Operator | Semicolon) && self.text(t) == sign)
    }

    /// Whether the token `ahead` opens a `SELECT` in parentheses.
    fn subquery_at(&self, ahead: usize) -> bool {
        let word = self.word_at(ahead + 1);
        let selects = ["SELECT", "WITH"].iter();
        self.sign_at(ahead, "(") && selects.clone().any(|w| w.eq_ignore_ascii_case(word))
    }

    fn next(&mut self) {
        self.pos += 1;
    }

    fn eat_word(&mut self, word: &str) -> bool {
        let found = self.at_any(&[word]);
        self.pos += usize::from(found);
        found
    }

    fn eat_sign(&mut self, sign: &str) -> bool {
        let found = self.sign_at(0, sign);
        self.pos += usize::from(found);
        found
    }

    fn expect_word(&mut self, word: &'static str) -> Parsed<()> {
        match self.eat_word(word) {
            true => Ok(()),
            false => Err(self.refuse(Wanted::Word(word))),
        }
    }

    fn expect_sign(&mut self, sign: &'static str) -> Parsed<()> {
        match self.eat_sign(sign) {
            true => Ok(()),
            false => Err(self.refuse(Wanted::Word(sign))),
        }
    }

    /// Where the next token starts, or the text ends.
    fn here(&self) -> usize {
        self.peek().map_or_else(|| self.last_end(), |t| t.start)
    }

    /// Where the token before the next one ends.
    fn last_end(&self) -> usize {
        let last = self.pos.checked_sub(1).and_then(|i| self.tokens.get(i));
        last.map_or(0, |t| t.end)
    }

    /// From `start` to the last token read.
    fn since(&self, start: usize) -> Span {
        let end = self.last_end();
        Span { start, end }
    }

    /// The refusal of `span`, with its text.
    fn refusal(&self, what: impl FnOnce(String) -> SqlErrorKind, span: Span) -> SqlError {
        SqlError {
            what: what(part(&self.src[span.start..span.end])),
            at: span.start,
        }
    }

    /// Reads with `read` one level deeper.
    fn nested<T>(&mut self, read: impl FnOnce(&mut Self) -> Parsed<T>) -> Parsed<T> {
        if self.level >= MAX_DEPTH {
            let (what, at) = (SqlErrorKind::TooDeep, self.here());
            return Err(SqlError { what, at });
        }
        self.level += 1;
        let out = read(self);
        self.level -= 1;
        out
    }

    // The clauses.

    fn select(mut self) -> Parsed<Select> {
        if self.at_any(&["WITH"]) {
            let (what, at) = (SqlErrorKind::With, self.here());
            return Err(SqlError { what, at });
        }
        self.expect_word("SELECT")?;
        let distinct = self.eat_word("DISTINCT");
        let items = self.list(|p| p.item(distinct))?;
        self.from()?;
        let from = self.source()?;
        let joins = self.joins()?;
        let filter = self.condition_after("WHERE")?;
        let group = self.list_by("GROUP", Self::value)?;
        let having = self.condition_after("HAVING")?;
        let order = self.list_by("ORDER", Self::order)?;
        let (limit, offset) = self.limit()?;
        self.eat_sign(";");
        if self.peek().is_some() || self.open_comment.is_some() {
            return Err(self.refuse(Wanted::Clause));
        }
        Ok(Select {
            distinct,
            items,
            from,
            joins,
            filter,
            group,
            having,
            order,
            limit,
            offset,
        })
    }

    /// One part or more, read by `read`, with commas between them.
    fn list<T>(&mut self, read: impl Fn(&mut Self) -> Parsed<T>) -> Parsed<Vec<T>> {
        let mut all = vec![read(self)?];
        while self.eat_sign(",") {
            all.push(read(self)?);
        }
        Ok(all)
    }

    /// The list after `word` and `BY`, empty without them.
    fn list_by<T>(&mut self, word: &str, read: fn(&mut Self) -> Parsed<T>) -> Parsed<Vec<T>> {
        if !self.eat_word(word) {
            return Ok(Vec::new());
        }
        self.expect_word("BY")?;
        self.list(read)
    }

    fn condition_after(&mut self, word: &str) -> Parsed<Option<Cond>> {
        match self.eat_word(word) {
            true => self.condition().map(Some),
            false => Ok(None),
        }
    }

    fn item(&mut self, distinct: bool) -> Parsed<Item> {
        let start = self.here();
        let all = if self.eat_sign("*") {
            Item::All(At(start))
        } else if self.is_name(0) && self.sign_at(1, ".") && self.sign_at(2, "*") {
            let name = self.name(Wanted::Value)?;
            self.pos += 2;
            Item::AllOf(name, At(start))
        } else {
            let value = self.value()?;
            return Ok(Item::Value(value, self.alias()?));
        };
        match distinct {
            true => Err(self.refusal(SqlErrorKind::DistinctAll, self.since(start))),
            false => Ok(all),
        }
    }

    /// Reads the word `FROM`.
    fn from(&mut self) -> Parsed<()> {
        if self.eat_word("FROM") {
            return Ok(());
        }
        let ends = self.peek().is_none() && self.open_comment.is_none();
        let clauses = ["WHERE", "GROUP", "HAVING", "ORDER", "LIMIT", "OFFSET"];
        if ends || self.sign_at(0, ";") || self.at_any(&clauses) {
            let (what, at) = (SqlErrorKind::NoFrom, self.here());
            return Err(SqlError { what, at });
        }
        Err(self.refuse(Wanted::Either(",", "FROM")))
    }

    /// The name after `AS`, or alone on the line of what it names: a word on
    /// the next line may be JavaScript.
    fn alias(&mut self) -> Parsed<Option<Alias>> {
        if !self.eat_word("AS") {
            let new_line = self.src[self.last_end()..self.here()].contains('\n');
            if new_line || !self.is_name(0) {
                return Ok(None);
            }
        }
        let at = At(self.here());
        let name = self.name(Wanted::Name)?;
        Ok(Some(Alias { name, at }))
    }

    /// A collection, with its alias.
    fn source(&mut self) -> Parsed<Source> {
        let start = self.here();
        if !self.is_name(0) {
            return Err(self.refuse(Wanted::Collection));
        }
        let mut collection = self.collection_part()?;
        loop {
            // `logs.2024`: the lexer takes `.2024` for a number.
            if let Some(digits) = self.digits_after_dot() {
                collection.push_str(digits);
                self.next();
            } else if self.eat_sign(".") {
                if !self.is_any_name(0) {
                    return Err(self.refuse(Wanted::Name));
                }
                collection.push('.');
                collection.push_str(&self.collection_part()?);
            } else {
                break;
            }
        }
        if collection.starts_with('$') {
            Name::new(&collection, start)?;
        }
        let name = match self.alias()? {
            Some(alias) => alias.name,
            None => {
                let last = collection.rsplit('.').next().unwrap_or_default();
                Name::new(last, start)?
            }
        };
        let at = At(start);
        Ok(Source {
            collection,
            name,
            at,
        })
    }

    /// The next token, a name, as a part of the name of a collection: with
    /// quotes, it may have dots.
    fn collection_part(&mut self) -> Parsed<String> {
        let at = self.here();
        let part = self.name_text()?;
        if part.is_empty() || part.contains('\0') {
            Name::new(&part, at)?;
        }
        Ok(part)
    }

    /// The next token when it is right after a name and is a `.` with words
    /// after it of which the first starts with a digit.
    fn digits_after_dot(&self) -> Option<&'s str> {
        let t = self.peek()?;
        let text = self.text(t);
        let is_word = |word: &str| {
            let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
            !word.is_empty() && word.bytes().all(plain)
        };
        let words = text.strip_prefix('.')?;
        let found = t.kind == TokenKind::Number
            && t.start == self.last_end()
            && words.split('.').all(is_word);
        found.then_some(text)
    }

    fn joins(&mut self) -> Parsed<Vec<Join>> {
        let mut joins = Vec::new();
        loop {
            let start = self.here();
            let kind = if self.at_any(&["JOIN"]) || self.eat_word("INNER") {
                JoinKind::Inner
            } else if self.eat_word("LEFT") {
                self.eat_word("OUTER");
                JoinKind::Left
            } else if self.at_any(&["RIGHT", "FULL", "CROSS"]) {
                let right = self.at_any(&["RIGHT"]);
                self.next();
                self.eat_word("OUTER");
                self.expect_word("JOIN")?;
                let mut refusal = self.refusal(SqlErrorKind::OtherJoin, self.since(start));
                if right {
                    refusal.what = SqlErrorKind::RightJoin;
                }
                return Err(refusal);
            } else if self.at_any(&["NATURAL"]) {
                return Err(self.join_by_name());
            } else if self.sign_at(0, ",") {
                let (what, at) = (SqlErrorKind::CommaJoin, start);
                return Err(SqlError { what, at });
            } else {
                return Ok(joins);
            };
            self.expect_word("JOIN")?;
            let source = self.source()?;
            if self.at_any(&["USING"]) {
                return Err(self.join_by_name());
            }
            self.expect_word("ON")?;
            let on = self.condition()?;
            joins.push(Join { kind, source, on });
        }
    }

    /// The refusal of the next word, `NATURAL` or `USING`.
    fn join_by_name(&mut self) -> SqlError {
        let start = self.here();
        self.next();
        self.refusal(SqlErrorKind::JoinByName, self.since(start))
    }

    fn order(&mut self) -> Parsed<Order> {
        let by = self.value()?;
        let descending = self.eat_word("DESC");
        if !descending {
            self.eat_word("ASC");
        }
        let start = self.here();
        if self.eat_word("NULLS") {
            let first = self.eat_word("FIRST");
            if !first && !self.eat_word("LAST") {
                return Err(self.refuse(Wanted::Either("FIRST", "LAST")));
            }
            // The server takes `NULL` for the smallest value.
            if first == descending {
                return Err(self.refusal(SqlErrorKind::NullsOrder, self.since(start)));
            }
        }
        Ok(Order { by, descending })
    }

    /// The rows of `LIMIT` and the ones of `OFFSET`.
    fn limit(&mut self) -> Parsed<(Option<u64>, Option<u64>)> {
        let mut limit = None;
        if self.eat_word("LIMIT") {
            let first = self.count()?;
            if self.eat_sign(",") {
                return Ok((Some(self.count()?), Some(first)));
            }
            limit = Some(first);
        }
        let offset = match self.eat_word("OFFSET") {
            true => Some(self.count()?),
            false => None,
        };
        Ok((limit, offset))
    }

    fn count(&mut self) -> Parsed<u64> {
        let digits = |t: &Token| self.text(*t).bytes().all(|b| b.is_ascii_digit());
        let Some(t) = self.peek().filter(digits) else {
            return Err(self.refuse(Wanted::Count));
        };
        // The server counts rows in 64 bits with a sign.
        let Ok(rows) = self.text(t).parse::<i64>() else {
            return Err(self.refusal(SqlErrorKind::NumberSize, span(t)));
        };
        self.next();
        Ok(rows.unsigned_abs())
    }

    // The names.

    /// Whether the token `ahead` may be a name: a word that is not reserved, or
    /// one in quotes.
    fn is_name(&self, ahead: usize) -> bool {
        self.is_any_name(ahead) && !words::is_reserved(self.word_at(ahead))
    }

    /// Whether the token `ahead` may be a name after a dot, where no word is
    /// reserved.
    fn is_any_name(&self, ahead: usize) -> bool {
        let name = |t| is_word(t) || t.kind == TokenKind::QuotedIdentifier;
        self.peek_at(ahead).is_some_and(name)
    }

    /// The text of the next token, a word or a name in quotes.
    fn name_text(&mut self) -> Parsed<String> {
        let Some(t) = self.peek() else {
            return Err(self.refuse(Wanted::Name));
        };
        let name = if t.kind == TokenKind::QuotedIdentifier {
            let Some(name) = literal::unquote(self.text(t)) else {
                return Err(self.refusal(SqlErrorKind::UnclosedName, span(t)));
            };
            name
        } else {
            self.check_word(t)?;
            self.text(t).to_string()
        };
        self.next();
        Ok(name)
    }

    /// Refuses a word with no quotes that has more than letters, digits, `_`
    /// and `$`. The lexer takes a no-break space or a `’` for a letter, and the
    /// word would be a field that no document has.
    fn check_word(&self, t: Token) -> Parsed<()> {
        let text = self.text(t);
        // A mark that goes over a letter has no width.
        let is_mark = |c| unicode_width::UnicodeWidthChar::width(c) == Some(0);
        let is_odd = |c: &char| {
            is_hidden(*c) || !(c.is_alphanumeric() || matches!(c, '_' | '$') || is_mark(*c))
        };
        match text.chars().find(is_odd) {
            Some(c) => Err(SqlError {
                what: SqlErrorKind::OddCharacter(part(text), c),
                at: t.start,
            }),
            None => Ok(()),
        }
    }

    /// The next token as a name.
    fn name(&mut self, wanted: Wanted) -> Parsed<Name> {
        if !self.is_name(0) {
            return Err(self.refuse(wanted));
        }
        let at = self.here();
        Name::new(&self.name_text()?, at)
    }

    /// A path: names with dots between them, of which only the first cannot be
    /// a reserved word.
    fn path(&mut self) -> Parsed<Vec<Name>> {
        let mut path = vec![self.name(Wanted::Value)?];
        while self.eat_sign(".") {
            if !self.is_any_name(0) {
                return Err(self.refuse(Wanted::Name));
            }
            let at = self.here();
            path.push(Name::new(&self.name_text()?, at)?);
        }
        Ok(path)
    }

    fn value(&mut self) -> Parsed<Expr> {
        Ok(self.tall_value()?.node)
    }
}
