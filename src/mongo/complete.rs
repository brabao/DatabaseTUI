//! Autocomplete of the MongoDB shell: pure functions with no UI and no I/O.
//!
//! [`analyze`] reads the statement under the cursor and reports what fits there (the
//! [`Want`]) and the typed prefix; [`complete`] turns that context and the metadata
//! catalog into the ranked list, with the list types of [`crate::sql::complete`]. The
//! names of methods and global functions come from [`super::methods`].

use crate::db::types::TableType;
use crate::fuzzy::Matcher;
use crate::lang::token::{Token, TokenKind};
use crate::metadata::Catalog;
use crate::sql::complete::{
    alphabetical, Completion, Insertion, Item, ItemKind, MetaStatus, MAX_ITEMS,
};

use super::lexer::is_ident_part;
use super::methods;
use super::{split_statements, tokenize};

/// What fits at the cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Want {
    /// Nothing (inside a string or comment, after an unknown value, a declaration...).
    None,
    /// A global name: `db` and the shell's functions; `use` and `show` too at
    /// `statement_start`.
    Global {
        /// Whether the name starts the statement.
        statement_start: bool,
    },
    /// After `db.` (`database: None`, the tab's) or `db.getSiblingDB("x").` (`Some("x")`):
    /// collections and database methods.
    Database {
        /// The database `getSiblingDB` names, if any.
        database: Option<String>,
    },
    /// After a collection: collection methods.
    Collection,
    /// After a call that returns a cursor: its methods.
    Cursor {
        /// Whether the cursor is the one of `aggregate`.
        aggregate: bool,
    },
    /// After `use `: databases.
    UseDatabase,
    /// After `show `: what `show` takes.
    Show,
}

/// The cursor's context in a script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Context {
    /// What fits at the cursor.
    pub want: Want,
    /// The name typed before the cursor.
    pub prefix: String,
    /// Byte of the source where that name starts (what accepting replaces from).
    pub start: usize,
    /// Byte where the name around the cursor ends (what `Tab` replaces to).
    pub word_end: usize,
}

impl Context {
    /// Whether some name fits (`want` is not `None`).
    pub fn fits(&self) -> bool {
        self.want != Want::None
    }

    /// The database the context lists the collections of when it names one
    /// (`getSiblingDB("x").`).
    pub fn named_database(&self) -> Option<&str> {
        match &self.want {
            Want::Database { database } => database.as_deref(),
            _ => None,
        }
    }
}

/// The most calls and members walked back from the cursor (deeper chains get nothing).
pub const MAX_CHAIN: usize = 32;

/// The keywords an expression or a statement follows (`new Obj`, `await db`,
/// `else db`...): a global name fits after them, `use` and `show` excepted.
const EXPRESSION_KEYWORDS: &[&str] = &[
    "await", "case", "delete", "do", "else", "in", "new", "of", "return", "throw", "typeof",
    "void", "yield",
];

/// What `show` takes.
const SHOW: &[&str] = &["collections", "databases", "dbs", "tables"];

/// Names the shell's objects answer in their own way, whatever their kind: `then`
/// (`undefined`, for `await`), `toString`, `toJSON` and `valueOf`.
const OWN_KEYS: &[&str] = &["then", "toString", "toJSON", "valueOf"];

/// The context at byte `cursor` of `src` (any text around the statement, as the editor's
/// window gives it).
///
/// The statement is the last one [`split_statements`] finds in the text up to the cursor
/// with a name character (`_`) in the cursor's place, so an empty prefix still forms a
/// token and the splitting rules decide whether the cursor started a new statement. When
/// that character falls inside a string, comment, regular expression or template text,
/// nothing fits. Else the significant tokens before the prefix are read backwards:
///
/// - `<value>.` (or `?.`) fits what that value has: `db` (not after a `.`) and
///   `db.getSiblingDB("x")` are databases; `<database>.<name>`, `<collection>.<name>`
///   (when `name` is not a method of the receiver), `<receiver>["name"]` and
///   `db.getCollection("x")` are collections; `find(…)`, `aggregate(…)` and the cursor
///   methods that return the cursor are cursors. The arguments of `getSiblingDB` and
///   `getCollection` count only as a string literal without a backslash; at most
///   [`MAX_CHAIN`] calls and members are walked;
/// - `use` or `show` as the only token: databases, or what `show` takes;
/// - nothing, `(`, `,`, `[`, `{`, `${`, `:`, an operator or a keyword an expression or a
///   statement follows (`return`, `new`, `await`, `typeof`, `void`, `delete`, `throw`,
///   `case`, `in`, `of`, `yield`, `else`, `do`): a global name.
///
/// Anything else fits nothing. With [`Want::None`] the prefix is empty and
/// `start == word_end == cursor`.
///
/// A `cursor` past the end of `src` reads as at its end, and one inside a char as at that
/// char's start.
pub fn analyze(src: &str, cursor: usize) -> Context {
    let mut cursor = cursor.min(src.len());
    while !src.is_char_boundary(cursor) {
        cursor -= 1;
    }
    let nothing = Context {
        want: Want::None,
        prefix: String::new(),
        start: cursor,
        word_end: cursor,
    };
    let probe = format!("{}_", &src[..cursor]);
    let tokens = tokenize(&probe);
    // The `_` ends the probe, so the last token holds it.
    let Some(word) = tokens.last().filter(|t| t.kind == TokenKind::Identifier) else {
        return nothing;
    };
    let start = split_statements(&probe)
        .last()
        .map_or(word.start, |r| r.start);
    let first = tokens.partition_point(|t| t.start < start);
    let before: Vec<Token> = tokens[first..tokens.len() - 1]
        .iter()
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment))
        .copied()
        .collect();
    let want = want_after(&probe, &before);
    if want == Want::None {
        return nothing;
    }
    let rest = &src[cursor..];
    let word_end = cursor
        + rest
            .char_indices()
            .find(|&(_, c)| !is_ident_part(c))
            .map_or(rest.len(), |(i, _)| i);
    Context {
        want,
        prefix: probe[word.start..cursor].to_string(),
        start: word.start,
        word_end,
    }
}

/// What fits after the significant tokens `toks` of the statement.
fn want_after(src: &str, toks: &[Token]) -> Want {
    let text = |t: &Token| &src[t.start..t.end];
    match toks {
        [] => Want::Global {
            statement_start: true,
        },
        [only] if only.kind == TokenKind::Identifier && text(only) == "use" => Want::UseDatabase,
        [only] if only.kind == TokenKind::Identifier && text(only) == "show" => Want::Show,
        [receiver @ .., dot] if is_dot(src, dot) => value(src, receiver, 0),
        [.., last] => {
            let global = match last.kind {
                TokenKind::Operator | TokenKind::Semicolon => true,
                TokenKind::Punct => matches!(text(last), "(" | "," | "[" | "{" | "${" | ":"),
                TokenKind::Keyword => EXPRESSION_KEYWORDS.contains(&text(last)),
                _ => false,
            };
            if global {
                Want::Global {
                    statement_start: false,
                }
            } else {
                Want::None
            }
        }
    }
}

/// Whether `t` is a member access: `.` or `?.`.
fn is_dot(src: &str, t: &Token) -> bool {
    matches!(
        (t.kind, &src[t.start..t.end]),
        (TokenKind::Punct, ".") | (TokenKind::Operator, "?.")
    )
}

/// What the value the tokens `toks` end with has to offer after a `.`: a database, a
/// collection, a cursor or nothing. `depth` counts the calls and members walked so far.
fn value(src: &str, toks: &[Token], depth: usize) -> Want {
    if depth >= MAX_CHAIN {
        return Want::None;
    }
    let Some((last, rest)) = toks.split_last() else {
        return Want::None;
    };
    let text = &src[last.start..last.end];
    match (last.kind, text) {
        (TokenKind::Identifier, "db") if !rest.last().is_some_and(|t| is_dot(src, t)) => {
            Want::Database { database: None }
        }
        (TokenKind::Identifier, name) => match rest.split_last() {
            Some((dot, receiver)) if is_dot(src, dot) => {
                member(value(src, receiver, depth + 1), name)
            }
            _ => Want::None,
        },
        (TokenKind::Punct, "]") => {
            let Some(open) = opening(src, rest) else {
                return Want::None;
            };
            match (&rest[..open], &rest[open + 1..]) {
                (receiver, [key]) => match literal(src, key) {
                    Some(name) => member(value(src, receiver, depth + 1), name),
                    None => Want::None,
                },
                _ => Want::None,
            }
        }
        (TokenKind::Punct, ")") => {
            let Some(open) = opening(src, rest) else {
                return Want::None;
            };
            let args = &rest[open + 1..];
            match &rest[..open] {
                [receiver @ .., dot, name]
                    if is_dot(src, dot) && name.kind == TokenKind::Identifier =>
                {
                    let name = &src[name.start..name.end];
                    call(src, value(src, receiver, depth + 1), name, args)
                }
                _ => Want::None,
            }
        }
        _ => Want::None,
    }
}

/// What member `name` of a value that offers `receiver` is: a collection, unless it is a
/// method of the receiver or a name the shell's objects answer in their own way.
fn member(receiver: Want, name: &str) -> Want {
    if OWN_KEYS.contains(&name) {
        return Want::None;
    }
    match receiver {
        Want::Database { .. } if !methods::DATABASE.contains(&name) => Want::Collection,
        Want::Collection if !methods::COLLECTION.contains(&name) => Want::Collection,
        _ => Want::None,
    }
}

/// What calling method `name` with the argument tokens `args` on a value that offers
/// `receiver` returns.
fn call(src: &str, receiver: Want, name: &str, args: &[Token]) -> Want {
    let named = || match args {
        [arg] => literal(src, arg),
        _ => None,
    };
    match (receiver, name) {
        (Want::Database { .. }, "getSiblingDB") => match named() {
            Some(db) => Want::Database {
                database: Some(db.to_string()),
            },
            None => Want::None,
        },
        (Want::Database { .. }, "getCollection") if named().is_some() => Want::Collection,
        (Want::Database { .. } | Want::Collection, "aggregate") => Want::Cursor { aggregate: true },
        (Want::Collection, "find") => Want::Cursor { aggregate: false },
        (Want::Cursor { aggregate }, name)
            if methods::CURSOR_CHAIN.contains(&name)
                && cursor_methods(aggregate).contains(&name) =>
        {
            Want::Cursor { aggregate }
        }
        _ => Want::None,
    }
}

/// The methods of the cursor of `aggregate` or of `find`.
fn cursor_methods(aggregate: bool) -> &'static [&'static str] {
    if aggregate {
        methods::AGGREGATE_CURSOR
    } else {
        methods::FIND_CURSOR
    }
}

/// The index in `toks` of the bracket that the one right after them closes.
fn opening(src: &str, toks: &[Token]) -> Option<usize> {
    let mut depth = 1usize;
    for (i, t) in toks.iter().enumerate().rev() {
        if t.kind != TokenKind::Punct {
            continue;
        }
        match &src[t.start..t.end] {
            ")" | "]" | "}" => depth += 1,
            "(" | "[" | "{" | "${" => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// The text of `t` when it is a closed `'` or `"` string literal without a backslash.
fn literal<'s>(src: &'s str, t: &Token) -> Option<&'s str> {
    let text = &src[t.start..t.end];
    let quote = text.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
    let inner = text.get(1..text.len().checked_sub(1)?)?;
    (t.kind == TokenKind::String && text.ends_with(quote) && !inner.contains('\\')).then_some(inner)
}

/// Everything [`complete`] reads.
#[derive(Clone, Copy)]
pub struct Request<'a> {
    /// The analyzed context at the cursor.
    pub context: &'a Context,
    /// The tab's metadata, if it has a connection.
    pub catalog: Option<&'a Catalog<'a>>,
    /// The database `db` points at in the tab.
    pub database: &'a str,
    /// `Ctrl+Space`: globals need no typed character.
    pub manual: bool,
}

/// The ranked list, with the state of the metadata it needs.
///
/// What is offered depends on [`Context::want`], in bands:
///
/// - [`Want::Global`]: `db`, then `use` and `show` (at the start of the statement), then
///   the shell's functions; only names the prefix starts, with case, and only with a
///   typed character unless [`Request::manual`];
/// - [`Want::Database`]: the collections and views of the database (the one
///   `getSiblingDB` names, else [`Request::database`]), then the database methods;
/// - [`Want::Collection`] and [`Want::Cursor`]: the methods of the collection or cursor;
/// - [`Want::UseDatabase`]: the databases; [`Want::Show`]: what `show` takes.
///
/// Except for globals, the candidates are the ones that fuzzy-match the prefix. Within a
/// band, with an empty prefix, they are in alphabetical order; with one, the exact prefix
/// (without case) first, then the matcher's score, the shorter and the alphabetical order.
/// At most [`MAX_ITEMS`] are kept. Methods and functions insert `name()` with the cursor
/// between the parentheses; a collection whose name is not valid after `db.` inserts
/// `getCollection("name")`; the rest insert their name.
///
/// The status follows the catalog's state of the database listed for
/// [`Want::Database`], is [`MetaStatus::Loading`] until the databases are listed for
/// [`Want::UseDatabase`], and is [`MetaStatus::Ready`] for the rest.
pub fn complete(req: &Request) -> Completion {
    let ctx = req.context;
    let mut found = Found::new(&ctx.prefix);
    let mut status = MetaStatus::Ready;
    match &ctx.want {
        Want::None => {}
        Want::Global { statement_start } => {
            if !ctx.prefix.is_empty() || req.manual {
                found.by_prefix = true;
                found.add(0, ItemKind::Keyword, "db");
                if *statement_start {
                    found.add(1, ItemKind::Keyword, "use");
                    found.add(1, ItemKind::Keyword, "show");
                }
                found.all(2, ItemKind::Function, methods::GLOBALS);
            }
        }
        Want::Database { .. } => {
            let database = ctx.named_database().unwrap_or(req.database);
            if let Some(cat) = req.catalog {
                status = MetaStatus::of(&cat.state(database));
                for t in cat.tables(database) {
                    let kind = match t.kind {
                        TableType::Table => ItemKind::Table,
                        TableType::View => ItemKind::View,
                    };
                    found.add(0, kind, &t.name);
                }
            }
            found.all(1, ItemKind::Function, methods::DATABASE);
        }
        Want::Collection => found.all(0, ItemKind::Function, methods::COLLECTION),
        Want::Cursor { aggregate } => found.all(0, ItemKind::Function, cursor_methods(*aggregate)),
        Want::UseDatabase => {
            if let Some(cat) = req.catalog {
                if !cat.schemas_listed() {
                    status = MetaStatus::Loading;
                }
                for s in cat.schemas() {
                    found.add(0, ItemKind::Schema, &s.name);
                }
            }
        }
        Want::Show => found.all(0, ItemKind::Keyword, SHOW),
    }
    Completion {
        items: found.ranked(),
        status,
    }
}

/// A candidate that matched the prefix.
struct Cand<'s> {
    /// The band, best first.
    band: u8,
    kind: ItemKind,
    label: &'s str,
    /// The label starts with the prefix, without case.
    exact: bool,
    score: u32,
    len: usize,
}

/// The candidates that match the prefix, as they are found.
struct Found<'s> {
    matcher: Matcher,
    prefix: &'s str,
    /// The prefix, lowercased, for the exact-prefix test.
    lower: Vec<char>,
    /// Only labels the prefix starts, with case (global names).
    by_prefix: bool,
    cands: Vec<Cand<'s>>,
}

impl<'s> Found<'s> {
    fn new(prefix: &'s str) -> Self {
        Found {
            matcher: Matcher::new(prefix),
            prefix,
            lower: prefix.chars().flat_map(char::to_lowercase).collect(),
            by_prefix: false,
            cands: Vec::new(),
        }
    }

    /// Keeps `label` if it matches the prefix.
    fn add(&mut self, band: u8, kind: ItemKind, label: &'s str) {
        if self.by_prefix && !label.starts_with(self.prefix) {
            return;
        }
        let Some(score) = self.matcher.score(label) else {
            return;
        };
        let mut chars = label.chars().flat_map(char::to_lowercase);
        let exact = self.lower.iter().all(|p| chars.next() == Some(*p));
        self.cands.push(Cand {
            band,
            kind,
            label,
            exact,
            score,
            len: label.chars().count(),
        });
    }

    /// [`Found::add`] for every label of `labels`.
    fn all(&mut self, band: u8, kind: ItemKind, labels: &'s [&'s str]) {
        for label in labels {
            self.add(band, kind, label);
        }
    }

    /// The best [`MAX_ITEMS`] candidates as items, in order (see [`complete`]).
    fn ranked(mut self) -> Vec<Item> {
        let empty = self.prefix.is_empty();
        let order = |a: &Cand, b: &Cand| {
            let tie = || {
                if empty {
                    alphabetical(a.label, b.label)
                } else {
                    a.len
                        .cmp(&b.len)
                        .then_with(|| alphabetical(a.label, b.label))
                }
            };
            a.band
                .cmp(&b.band)
                .then(b.exact.cmp(&a.exact))
                .then(b.score.cmp(&a.score))
                .then_with(tie)
        };
        let mut cands = std::mem::take(&mut self.cands);
        if cands.len() > MAX_ITEMS {
            cands.select_nth_unstable_by(MAX_ITEMS - 1, order);
            cands.truncate(MAX_ITEMS);
        }
        cands.sort_unstable_by(order);
        cands.into_iter().map(|c| self.item(c)).collect()
    }

    /// The item of a kept candidate, with its match positions and insertion.
    fn item(&mut self, c: Cand<'_>) -> Item {
        let positions = self
            .matcher
            .positions(c.label)
            .map(|(_, p)| p)
            .unwrap_or_default();
        Item {
            label: c.label.to_string(),
            kind: c.kind,
            detail: String::new(),
            insertion: insertion(c.kind, c.label),
            positions,
            qualifier: None,
            qualifier_written: false,
            written: None,
        }
    }
}

/// What accepting an item of `kind` labelled `label` inserts.
fn insertion(kind: ItemKind, label: &str) -> Insertion {
    let text = match kind {
        ItemKind::Function => {
            return Insertion::Text {
                text: format!("{label}()"),
                cursor: label.chars().count() + 1,
            }
        }
        ItemKind::Table | ItemKind::View if !plain_collection(label) => {
            let quoted = serde_json::to_string(label).expect("a string serializes");
            format!("getCollection({quoted})")
        }
        _ => label.to_string(),
    };
    Insertion::Text {
        cursor: text.chars().count(),
        text,
    }
}

/// Whether collection `name` can go as it is after `db.` and mean the collection: every
/// segment between dots is an identifier (`[A-Za-z_$][A-Za-z0-9_$]*`), the first is not a
/// database method, none after it is a collection method, and none is a name the shell's
/// objects answer in their own way (`then`, `toString`, `toJSON`, `valueOf`).
fn plain_collection(name: &str) -> bool {
    let ident = |s: &str| {
        let mut b = s.bytes();
        b.next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_' || c == b'$')
            && b.all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'$')
    };
    name.split('.').enumerate().all(|(i, seg)| {
        let methods = if i == 0 {
            methods::DATABASE
        } else {
            methods::COLLECTION
        };
        ident(seg) && !methods.contains(&seg) && !OWN_KEYS.contains(&seg)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::types::{SchemaInfo, TableInfo, TableType};
    use crate::db::worker::MetadataResponse;
    use crate::metadata::{LoadState, MetaKey, MetadataCache};
    use crate::mongo::methods;
    use crate::sql::complete::Insertion;

    /// `src` with `|` marking the cursor.
    fn at(src: &str) -> Context {
        let cursor = src.find('|').unwrap();
        analyze(&src.replacen('|', "", 1), cursor)
    }

    #[test]
    fn contexts_at_the_cursor() {
        let db = |d: Option<&str>| Want::Database {
            database: d.map(str::to_owned),
        };
        let find = Want::Cursor { aggregate: false };
        let global = || Want::Global {
            statement_start: false,
        };
        for (src, want, prefix) in [
            ("db.|", db(None), ""),
            ("db.pe|", db(None), "pe"),
            ("db.pedidos.f|", Want::Collection, "f"),
            ("db.pedidos\n  .find({a: 1})\n  .so|", find.clone(), "so"),
            ("db.c.aggregate([]).|", Want::Cursor { aggregate: true }, ""),
            ("db.c.find().sort({a: 1}).limit(5).|", find, ""),
            ("db.c.findOne().|", Want::None, ""),
            ("db.c.find.|", Want::None, ""),
            ("db.getSiblingDB('loja').|", db(Some("loja")), ""),
            ("db.getSiblingDB(\"loja\").pedidos.|", Want::Collection, ""),
            ("db.getCollection('a-b').|", Want::Collection, ""),
            ("db['a b'].|", Want::Collection, ""),
            ("db.a.b.|", Want::Collection, ""),
            ("use lo|", Want::UseDatabase, "lo"),
            ("show c|", Want::Show, "c"),
            (
                "d|",
                Want::Global {
                    statement_start: true,
                },
                "d",
            ),
            (
                "x = d|",
                Want::Global {
                    statement_start: false,
                },
                "d",
            ),
            ("db.c.find()\ndb.|", db(None), ""),
            ("const x = 1; db.|", db(None), ""),
            ("db.c.find({a: 'db.|'})", Want::None, ""),
            ("// db.|", Want::None, ""),
            ("var |", Want::None, ""),
            ("obj.|", Want::None, ""),
            ("foo.db.|", Want::None, ""),
            // `?.` reads as a member access, `${` as an opener.
            ("db?.pe|", db(None), "pe"),
            ("db.c?.find()?.|", Want::Cursor { aggregate: false }, ""),
            ("`n: ${d|", global(), "d"),
            ("`n: ${db.|", db(None), ""),
            // The database's `aggregate` returns the aggregate cursor.
            ("db.aggregate([]).|", Want::Cursor { aggregate: true }, ""),
            // `getCollection` names a collection only with a string literal.
            ("db.getCollection(x).|", Want::None, ""),
            ("db.getCollection('a' + b).|", Want::None, ""),
            // After a keyword that takes an expression or starts a statement.
            ("new Obj|", global(), "Obj"),
            ("await d|", global(), "d"),
            ("x = typeof d|", global(), "d"),
            ("void d|", global(), "d"),
            ("delete d|", global(), "d"),
            ("throw d|", global(), "d"),
            ("switch (x) { case d|", global(), "d"),
            ("if (k in d|", global(), "d"),
            ("for (const k of d|", global(), "d"),
            ("function* g() { yield d|", global(), "d"),
            ("if (x) f(); else d|", global(), "d"),
            ("do d|", global(), "d"),
            ("return d|", global(), "d"),
            ("if d|", Want::None, ""),
        ] {
            let c = at(src);
            assert_eq!((c.want, c.prefix.as_str()), (want, prefix), "{src:?}");
        }
        let deep = format!("db.c.find(){}.|", ".sort({})".repeat(MAX_CHAIN + 1));
        assert_eq!(at(&deep).want, Want::None);
    }

    #[test]
    fn any_cursor_is_read_without_panicking() {
        let global = Want::Global {
            statement_start: false,
        };
        // Non-ASCII before the cursor.
        let src = "// é ☕\ndb.ação.f";
        let c = analyze(src, src.len());
        assert_eq!((c.want, c.prefix.as_str()), (Want::Collection, "f"));
        // Inside a multibyte char: read from that char's start.
        let c = analyze("db.\u{e7}", 4);
        assert_eq!(
            (c.want, c.prefix.as_str(), c.start, c.word_end),
            (Want::Database { database: None }, "", 3, 5)
        );
        let c = analyze("x = ☕", 6);
        assert_eq!((c.want, c.start, c.word_end), (global.clone(), 4, 4));
        // Past the end: read at the end.
        let c = analyze("db.pe", 99);
        assert_eq!(
            (c.want, c.prefix.as_str(), c.start, c.word_end),
            (Want::Database { database: None }, "pe", 3, 5)
        );
        let c = analyze("", 3);
        assert_eq!((c.start, c.word_end), (0, 0));
        // Unterminated strings, templates, regular expressions and comments: nothing fits.
        for src in [
            "db.c.find({a: 'x",
            "db.c.find({a: \"x",
            "x = `a",
            "x = `a ${b} c",
            "x = /ab",
            "/* db.",
            "// db.",
        ] {
            let c = analyze(src, src.len());
            assert_eq!((c.want, c.start), (Want::None, src.len()), "{src:?}");
        }
        // Unclosed brackets: the name inside them.
        for (src, prefix) in [
            ("db.c.find({a: d", "d"),
            ("db.c.find(", ""),
            ("x = [1, [d", "d"),
            ("x = `a ${d", "d"),
        ] {
            let c = analyze(src, src.len());
            assert_eq!(
                (c.want, c.prefix.as_str()),
                (global.clone(), prefix),
                "{src:?}"
            );
        }
    }

    #[test]
    fn ranges_for_enter_and_tab() {
        let c = at("db.ped|idos.find()");
        assert_eq!((c.start, c.word_end, c.prefix.as_str()), (3, 10, "ped"));
        let none = at("db.c.find({a: 'x|y'})");
        assert_eq!(
            (none.want, none.prefix.as_str(), none.start, none.word_end),
            (Want::None, "", 16, 16)
        );
    }

    /// A catalog where database `test` lists `pedidos`, `a-b`, `stats`, `c.sub`, `c.find`,
    /// `then` and the view `vw`, and the databases `loja` and `test` are listed (`loja` never
    /// loaded).
    fn catalog_fixture() -> (MetadataCache, MetaKey, Vec<String>) {
        let key = MetaKey::new("m1", None);
        let mut cache = MetadataCache::default();
        let schemas = ["loja", "test"]
            .map(|name| SchemaInfo { name: name.into() })
            .to_vec();
        assert!(cache.apply(&key, 0, MetadataResponse::Schemas(schemas)));
        let table = |name: &str, kind| TableInfo {
            schema: "test".into(),
            name: name.into(),
            kind,
            partition_of: None,
        };
        let mut tables: Vec<TableInfo> = ["pedidos", "a-b", "stats", "c.sub", "c.find", "then"]
            .into_iter()
            .map(|n| table(n, TableType::Table))
            .collect();
        tables.push(table("vw", TableType::View));
        cache.set_schema_state(&key, "test", LoadState::Pending);
        assert!(cache.apply(
            &key,
            0,
            MetadataResponse::Tables {
                schema: "test".into(),
                tables
            }
        ));
        // Names only (Task 13 adds `set_tables_only`): mark the schema loaded by hand.
        cache.set_schema_state(&key, "test", LoadState::Loaded);
        (cache, key, vec!["test".to_string()])
    }

    fn labels(c: &Completion) -> Vec<(&str, char)> {
        c.items
            .iter()
            .map(|i| (i.label.as_str(), i.kind.letter()))
            .collect()
    }

    fn text(c: &Completion, label: &str) -> (String, usize) {
        match &c.items.iter().find(|i| i.label == label).unwrap().insertion {
            Insertion::Text { text, cursor } => (text.clone(), *cursor),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn candidates_for_each_context() {
        let (cache, key, path) = catalog_fixture();
        let cat = Catalog::new(&cache, &key, Some(&path));
        let run = |src: &str, manual: bool| {
            let ctx = at(src);
            complete(&Request {
                context: &ctx,
                catalog: Some(&cat),
                database: "test",
                manual,
            })
        };
        let c = run("db.|", false);
        assert_eq!(c.status, MetaStatus::Ready);
        assert_eq!(
            &labels(&c)[..7],
            [
                ("a-b", 't'),
                ("c.find", 't'),
                ("c.sub", 't'),
                ("pedidos", 't'),
                ("stats", 't'),
                ("then", 't'),
                ("vw", 'v')
            ]
        );
        assert!(labels(&c).contains(&("getSiblingDB", 'f')));
        assert_eq!(text(&run("db.c.f|", false), "find"), ("find()".into(), 5));
        let c = run("db.c.find().|", false);
        let cursor: Vec<_> = labels(&c).into_iter().map(|l| l.0).collect();
        assert_eq!(cursor, methods::FIND_CURSOR);
        let c = run("db.c.aggregate([]).|", false);
        let agg: Vec<_> = labels(&c).into_iter().map(|l| l.0).collect();
        assert_eq!(agg, methods::AGGREGATE_CURSOR);
        assert_eq!(labels(&run("use |", true)), [("loja", 's'), ("test", 's')]);
        assert_eq!(labels(&run("show |", true)).len(), 4);
        assert_eq!(labels(&run("Obj|", false)), [("ObjectId", 'f')]);
        assert_eq!(labels(&run("new Obj|", false)), [("ObjectId", 'f')]);
        for src in ["await d|", "throw d|", "if (x) f()\nelse d|", "case d|"] {
            assert_eq!(labels(&run(src, false))[0], ("db", 'k'), "{src:?}");
        }
        assert!(
            run("|", false).items.is_empty(),
            "globals need a typed char"
        );
        let c = run("|", true);
        let globals: Vec<_> = labels(&c).into_iter().map(|l| l.0).take(4).collect();
        assert_eq!(
            globals,
            ["db", "show", "use", "BinData"],
            "db, then use and show, then functions"
        );
        assert!(
            labels(&run("db.c.fnd|", false)).contains(&("find", 'f')),
            "fuzzy after a dot"
        );
        let sib = at("db.getSiblingDB('loja').|");
        assert_eq!(sib.named_database(), Some("loja"));
        let c = complete(&Request {
            context: &sib,
            catalog: Some(&cat),
            database: "test",
            manual: false,
        });
        assert_eq!(c.status, MetaStatus::Loading);
    }

    #[test]
    fn collection_names_insert_as_runnable_code() {
        let (cache, key, path) = catalog_fixture();
        let cat = Catalog::new(&cache, &key, Some(&path));
        let ctx = at("db.|");
        let c = complete(&Request {
            context: &ctx,
            catalog: Some(&cat),
            database: "test",
            manual: false,
        });
        assert_eq!(text(&c, "pedidos").0, "pedidos");
        assert_eq!(text(&c, "c.sub").0, "c.sub");
        assert_eq!(text(&c, "a-b").0, "getCollection(\"a-b\")");
        assert_eq!(
            text(&c, "stats").0,
            "getCollection(\"stats\")",
            "the collection, not the method"
        );
        assert_eq!(
            text(&c, "c.find").0,
            "getCollection(\"c.find\")",
            "`db.c.find` is the method"
        );
        assert_eq!(
            text(&c, "then").0,
            "getCollection(\"then\")",
            "`db.then` is undefined"
        );
    }
}
