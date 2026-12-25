//! Reads a `SELECT` into its [tree](super::ast).
//!
//! A recursive descent over the tokens of the SQL lexer: the clauses and the
//! names here, conditions and expressions in [`expr`], functions in [`call`],
//! and in [`refuse`] what to say of a token that does not fit. The kind of a
//! token is only a hint: what a number, a word or a quoted text is comes from
//! its characters.
//!
//! No text overflows the stack. Whatever recurses goes through
//! [`Parser::nested`], and every node of the tree through [`tall`]; both stop
//! at [`MAX_DEPTH`] levels. `a + b - c…`, and the same with `*`, `||`, `AND`
//! and `OR`, is one level however long it is.

use crate::lang::token::{Token, TokenKind};
use crate::sql::{self, Dialect};

use super::ast::{
    Alias, At, Cond, Expr, Item, Join, JoinKind, Name, Order, Select, Source, Span, MAX_DEPTH,
};
use super::error::{is_hidden, part, SqlError, SqlErrorKind, Wanted};
use super::{literal, skip_comments, words};

mod call;
#[cfg(test)]
mod depth_tests;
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
    Parser::new(statement).select().map_err(|refusal| *refusal)
}

/// What the reading ends with when it stops. In a box, as the nodes are: the
/// stack holds one of each for every level.
type Refusal = Box<SqlError>;

type Parsed<T> = Result<T, Refusal>;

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
    node: Box<T>,
    height: usize,
}

/// The `node` at byte `at`, over others of at most `height` levels, when it is
/// not too deep.
fn tall<T>(node: T, height: usize, at: usize) -> Parsed<Tall<T>> {
    if height >= MAX_DEPTH {
        return Err(refusal_at(SqlErrorKind::TooDeep, at));
    }
    let (node, height) = (Box::new(node), height + 1);
    Ok(Tall { node, height })
}

fn refusal_at(what: SqlErrorKind, at: usize) -> Refusal {
    Box::new(SqlError { what, at })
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

    /// Whether the token of index `i` is on a later line than the one before it.
    fn starts_line(&self, i: usize) -> bool {
        let before = i.checked_sub(1).and_then(|i| self.tokens.get(i));
        let gap = before.zip(self.tokens.get(i));
        gap.is_some_and(|(before, t)| self.src[before.end..t.start].contains('\n'))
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
    fn refusal(&self, what: impl FnOnce(String) -> SqlErrorKind, span: Span) -> Refusal {
        let text = part(&self.src[span.start..span.end]);
        refusal_at(what(text), span.start)
    }

    /// Reads with `read` one level deeper.
    fn nested<T>(&mut self, read: impl FnOnce(&mut Self) -> Parsed<T>) -> Parsed<T> {
        if self.level >= MAX_DEPTH {
            return Err(refusal_at(SqlErrorKind::TooDeep, self.here()));
        }
        self.level += 1;
        let out = read(self);
        self.level -= 1;
        out
    }

    // The clauses.

    fn select(mut self) -> Parsed<Select> {
        if self.at_any(&["WITH"]) {
            return Err(refusal_at(SqlErrorKind::With, self.here()));
        }
        self.expect_word("SELECT")?;
        let distinct = self.eat_word("DISTINCT");
        if distinct && self.at_any(&["ON"]) && self.sign_at(1, "(") {
            let start = self.last_end() - "DISTINCT".len();
            self.next();
            let other = words::elsewhere("DISTINCT ON").unwrap_or_default();
            return Err(self.instead(other, self.since(start)));
        }
        self.no_hint()?;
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

    /// Refuses a word that tells another database how to run the `SELECT`, or how many rows
    /// it has. With what goes after a column, it is one.
    fn no_hint(&self) -> Parsed<()> {
        let is_column = self.peek_at(1).is_none_or(|t| {
            let after = self.text(t).to_ascii_uppercase();
            matches!(after.as_str(), "," | "." | "AS" | "FROM")
        });
        match self.peek() {
            Some(t) if words::is_hint(self.text(t)) && !is_column => {
                Err(self.refusal(SqlErrorKind::Hint, span(t)))
            }
            Some(t) if self.at_any(&["ALL"]) && !is_column => {
                Err(self.refusal(SqlErrorKind::Needless, span(t)))
            }
            Some(t) if self.at_any(&["TOP"]) => {
                let rows = self.peek_at(1).filter(|t| t.kind == TokenKind::Number);
                match rows.zip(words::elsewhere("TOP")) {
                    Some((rows, other)) => {
                        let (start, end) = (t.start, rows.end);
                        Err(self.instead(other, Span { start, end }))
                    }
                    None => Ok(()),
                }
            }
            _ => Ok(()),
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
        let excepts = self.at_any(&["EXCEPT", "EXCLUDE"]);
        if excepts && self.sign_at(1, "(") && !self.subquery_at(1) {
            self.next();
            return Err(self.refusal(SqlErrorKind::AllExcept, self.since(start)));
        }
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
            return Err(refusal_at(SqlErrorKind::NoFrom, self.here()));
        }
        Err(self.refuse(Wanted::Either(",", "FROM")))
    }

    /// The name after `AS`, or alone on the line of what it names: a word on
    /// the next line may be JavaScript.
    fn alias(&mut self) -> Parsed<Option<Alias>> {
        let has_as = self.eat_word("AS");
        if !has_as && (self.starts_line(self.pos) || !self.is_name(0)) {
            return Ok(None);
        }
        let at = At(self.here());
        // `AS 'Nome'`.
        if let Some(t) = self.peek().filter(|t| t.kind == TokenKind::String) {
            let text = literal::unquote(self.text(t));
            if let Some(name) = text.filter(|text| Name::new(text, t.start).is_ok()) {
                let other = part(&format!("\"{}\"", name.replace('"', "\"\"")));
                return Err(self.instead(&other, span(t)));
            }
        }
        let name = self.name(Wanted::Name)?;
        Ok(Some(Alias { name, at }))
    }

    /// A collection, with its alias.
    fn source(&mut self) -> Parsed<Source> {
        let start = self.here();
        if !self.is_name(0) {
            return Err(self.refuse(Wanted::Collection));
        }
        // `FROM ONLY t`.
        let more = self.is_name(1) || self.sign_at(1, "(");
        if let Some(t) = self.peek().filter(|_| self.at_any(&["ONLY"])) {
            if more && !self.starts_line(self.pos + 1) {
                return Err(self.refusal(SqlErrorKind::Hint, span(t)));
            }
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
        let at = At(start);
        // `t ANTI JOIN u` has no alias.
        let alias = match self.at_kind_of_join() {
            true => None,
            false => self.alias()?,
        };
        let (name, name_at) = match alias {
            Some(alias) => (alias.name, alias.at),
            None => {
                let last = collection.rsplit('.').next().unwrap_or_default();
                (Name::new(last, start)?, at)
            }
        };
        Ok(Source {
            collection,
            name,
            at,
            name_at,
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

    /// Whether the next words are a join that is not of the standard.
    fn at_kind_of_join(&self) -> bool {
        let is_kind = self.at_any(&["ANTI", "SEMI", "ASOF"]);
        is_kind && self.word_at(1).eq_ignore_ascii_case("JOIN")
    }

    fn joins(&mut self) -> Parsed<Vec<Join>> {
        let mut joins = Vec::new();
        loop {
            let start = self.here();
            let is_left = self.eat_word("LEFT");
            if is_left {
                self.eat_word("OUTER");
            }
            let is_right = self.at_any(&["RIGHT"]);
            if is_right || self.at_any(&["FULL", "CROSS"]) || self.at_kind_of_join() {
                self.next();
                self.eat_word("OUTER");
                // `RIGHT ANTI JOIN`.
                let is_kind = self.at_kind_of_join();
                self.pos += usize::from(is_kind);
                self.expect_word("JOIN")?;
                let refusal = self.refusal(SqlErrorKind::OtherJoin, self.since(start));
                return Err(match is_right && !is_kind {
                    true => refusal_at(SqlErrorKind::RightJoin, start),
                    false => refusal,
                });
            }
            if self.at_any(&["NATURAL"]) {
                return Err(self.join_by_name());
            }
            if self.sign_at(0, ",") && !is_left {
                return Err(refusal_at(SqlErrorKind::CommaJoin, start));
            }
            if !is_left && !self.eat_word("INNER") && !self.at_any(&["JOIN"]) {
                return Ok(joins);
            }
            self.expect_word("JOIN")?;
            let source = self.source()?;
            if self.at_any(&["USING"]) {
                return Err(self.join_by_name());
            }
            self.expect_word("ON")?;
            let on = self.condition()?;
            let kind = match is_left {
                true => JoinKind::Left,
                false => JoinKind::Inner,
            };
            joins.push(Join { kind, source, on });
        }
    }

    /// The refusal of the next word, `NATURAL` or `USING`.
    fn join_by_name(&mut self) -> Refusal {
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

    /// The rows of `LIMIT` and the ones of `OFFSET`, which go in any order.
    fn limit(&mut self) -> Parsed<(Option<u64>, Option<u64>)> {
        let (mut limit, mut offset) = (None, None);
        loop {
            let start = self.here();
            if limit.is_none() && self.eat_word("LIMIT") {
                if self.eat_word("ALL") {
                    return Err(self.refusal(SqlErrorKind::Needless, self.since(start)));
                }
                limit = Some(self.count()?);
                if offset.is_none() && self.eat_sign(",") {
                    offset = limit;
                    limit = Some(self.count()?);
                }
            } else if offset.is_none() && self.eat_word("OFFSET") {
                offset = Some(self.count()?);
            } else {
                return Ok((limit, offset));
            }
        }
    }

    fn count(&mut self) -> Parsed<u64> {
        let digits = |t: &Token| self.text(*t).bytes().all(|b| b.is_ascii_digit());
        let Some(t) = self.peek().filter(digits) else {
            return Err(self.refuse(Wanted::Count));
        };
        // The server counts rows in 64 bits with a sign.
        let Ok(rows) = self.text(t).parse::<i64>() else {
            return Err(self.refusal(SqlErrorKind::CountSize, span(t)));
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
        let is_odd = |c: char| {
            is_hidden(c) || !(c.is_alphanumeric() || matches!(c, '_' | '$') || is_mark(c))
        };
        let Some((at, c)) = text.char_indices().find(|&(_, c)| is_odd(c)) else {
            return Ok(());
        };
        let quotes = "‘’‚‛“”„‟´′″«»‹›＇＂";
        let operator = match c {
            '\u{2010}'..='\u{2015}' | '\u{2212}' => Some("-"),
            '≥' => Some(">="),
            '≤' => Some("<="),
            '≠' => Some("<>"),
            _ => None,
        };
        Err(match c {
            c if operator.is_some() => {
                let what = SqlErrorKind::Operator(c.to_string(), operator);
                refusal_at(what, t.start + at)
            }
            c if is_hidden(c) || quotes.contains(c) => {
                self.refusal(|p| SqlErrorKind::OddCharacter(p, c), span(t))
            }
            c => self.refusal(|p| SqlErrorKind::NameCharacter(p, c), span(t)),
        })
    }

    /// The next token as a name.
    fn name(&mut self, wanted: Wanted) -> Parsed<Name> {
        match self.is_name(0) {
            true => self.any_name(),
            false => Err(self.refuse(wanted)),
        }
    }

    /// The next token as a name after a dot, where no word is reserved.
    fn any_name(&mut self) -> Parsed<Name> {
        if !self.is_any_name(0) {
            return Err(self.refuse(Wanted::Name));
        }
        let at = self.here();
        let quoted = self.src[at..].starts_with('"');
        let name = Name::new(&self.name_text()?, at)?;
        Ok(name.written_in_double_quotes(quoted))
    }

    /// A path: names with dots between them, of which only the first cannot be
    /// a reserved word.
    fn path(&mut self) -> Parsed<Vec<Name>> {
        let mut path = vec![self.name(Wanted::Value)?];
        while self.eat_sign(".") {
            path.push(self.any_name()?);
        }
        Ok(path)
    }

    fn value(&mut self) -> Parsed<Expr> {
        Ok(*self.tall_value()?.node)
    }
}
