//! The JavaScript a `SELECT` becomes, as a tree, and its text.
//!
//! This is the only place that writes a name, a text or a number of the person
//! as JavaScript. No variant of [`Js`] holds raw text: a text is escaped, and
//! the name of an operator is a constant of the program ([`Key::Op`]), which a
//! person's name ([`Key::Path`], [`Js::Field`]) can never be, as a [`Name`]
//! does not start with `$`.

use std::fmt::{self, Display, Formatter, Write};

use crate::mongo::methods;

use super::ast::Name;
use super::error::is_hidden;

/// A value of JavaScript.
///
/// As text, an array is one element a line, which is how a pipeline reads;
/// everything inside it, and any other value, is in one line.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Js {
    Null,
    Bool(bool),
    /// An integer. JavaScript holds one above 2^53 only as a `NumberLong`.
    Int(i64),
    Double(f64),
    /// A text. In an expression of the server one that starts with `$` is a
    /// field: whoever puts it there wraps it in `$literal`.
    Str(String),
    /// A regular expression. There is no flag for `.` to be a line break too: the
    /// shell drops it, and a person may take the text there.
    Regex {
        /// The pattern, with every character of a person's text through
        /// [`regex_quote`].
        source: String,
        ignore_case: bool,
    },
    /// The value of a path in an expression of the server: `"$a.b"`.
    Field(Vec<Name>),
    /// The same inside a variable: `"$$ROOT.a.b"`.
    Var(&'static str, Vec<Name>),
    /// The same inside a variable of [`Key::Internal`]: `"$$v0.a.b"`.
    InternalVar(&'static str, usize, Vec<Name>),
    /// A constructor of the shell: `ISODate("…")`.
    Call(&'static str, Vec<Js>),
    /// The keys are written in this order, but JavaScript puts the ones that are
    /// whole numbers (`"10"`) first: where the order means something, such as in
    /// `$sort`, none may be. The same key twice would leave only the last one.
    Object(Vec<(Key, Js)>),
    Array(Vec<Js>),
}

impl Js {
    /// `{name: of}`, where `name` is an operator or a stage.
    pub(crate) fn op(name: &'static str, of: Js) -> Js {
        Js::Object(vec![(Key::Op(name), of)])
    }

    /// `{name: [of, …]}`.
    pub(crate) fn ops(name: &'static str, of: Vec<Js>) -> Js {
        Js::op(name, Js::Array(of))
    }

    /// `body` with `variables`, or alone when there is none.
    pub(crate) fn with(variables: Vec<(Key, Js)>, body: Js) -> Js {
        if variables.is_empty() {
            return body;
        }
        let vars = (Key::Op("vars"), Js::Object(variables));
        Js::op("$let", Js::Object(vec![vars, (Key::Op("in"), body)]))
    }

    /// How many objects and arrays it has, one inside another. The engine takes
    /// 100 of them.
    pub(crate) fn levels(&self) -> usize {
        let inside = match self {
            Js::Object(entries) => entries.iter().map(|(_, js)| js.levels()).max(),
            Js::Array(items) => items.iter().map(Js::levels).max(),
            _ => return 0,
        };
        1 + inside.unwrap_or(0)
    }
}

/// A key of an object.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum Key {
    /// An operator, or another word that MongoDB gives a meaning to.
    Op(&'static str),
    /// A path of the person: `a.b`.
    Path(Vec<Name>),
    /// A name of the translation, with a number: `k0`.
    Internal(&'static str, usize),
}

/// The integers from `-MAX_SAFE` to `MAX_SAFE` are exact as numbers.
const MAX_SAFE: i64 = 1 << 53;

impl Display for Js {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Js::Array(items) if !items.is_empty() => {
                f.write_str("[\n")?;
                for (i, item) in items.iter().enumerate() {
                    f.write_str("  ")?;
                    inline(item, f)?;
                    f.write_str(if i + 1 < items.len() { ",\n" } else { "\n" })?;
                }
                f.write_str("]")
            }
            _ => inline(self, f),
        }
    }
}

/// Writes `js` in one line.
fn inline(js: &Js, f: &mut Formatter<'_>) -> fmt::Result {
    match js {
        Js::Null => f.write_str("null"),
        Js::Bool(b) => write!(f, "{b}"),
        Js::Int(n) if (-MAX_SAFE..=MAX_SAFE).contains(n) => write!(f, "{n}"),
        Js::Int(n) => write!(f, "NumberLong(\"{n}\")"),
        Js::Double(n) if n.is_nan() => f.write_str("NaN"),
        Js::Double(n) if n.is_infinite() => {
            f.write_str(if *n > 0.0 { "Infinity" } else { "-Infinity" })
        }
        // `Debug` keeps the exponent of a big number (`1e300`).
        Js::Double(n) => write!(f, "{n:?}"),
        Js::Str(text) => {
            f.write_char('"')?;
            text_inside(text, f)?;
            f.write_char('"')
        }
        Js::Regex {
            source,
            ignore_case,
        } => {
            regex(source, f)?;
            f.write_str(if *ignore_case { "i" } else { "" })
        }
        Js::Field(path) => {
            f.write_str("\"$")?;
            path_inside(path, f)?;
            f.write_char('"')
        }
        Js::Var(name, path) => variable(format_args!("{name}"), path, f),
        Js::InternalVar(name, n, path) => variable(format_args!("{name}{n}"), path, f),
        Js::Call(name, args) => {
            write!(f, "{name}(")?;
            list(args, f, inline)?;
            f.write_char(')')
        }
        Js::Array(items) => {
            f.write_char('[')?;
            list(items, f, inline)?;
            f.write_char(']')
        }
        Js::Object(entries) => {
            f.write_char('{')?;
            list(entries, f, |(key, value), f| {
                write_key(key, f)?;
                f.write_str(": ")?;
                inline(value, f)
            })?;
            f.write_char('}')
        }
    }
}

/// Writes the value of `path` inside the variable `name`.
fn variable(name: fmt::Arguments<'_>, path: &[Name], f: &mut Formatter<'_>) -> fmt::Result {
    write!(f, "\"$${name}")?;
    if !path.is_empty() {
        f.write_char('.')?;
    }
    path_inside(path, f)?;
    f.write_char('"')
}

/// Writes `items` with `write`, and `, ` between them.
fn list<T>(
    items: &[T],
    f: &mut Formatter<'_>,
    write: impl Fn(&T, &mut Formatter<'_>) -> fmt::Result,
) -> fmt::Result {
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            f.write_str(", ")?;
        }
        write(item, f)?;
    }
    Ok(())
}

fn write_key(key: &Key, f: &mut Formatter<'_>) -> fmt::Result {
    match key {
        Key::Op(name) => f.write_str(name),
        Key::Internal(name, n) => write!(f, "{name}{n}"),
        Key::Path(path) => match path.as_slice() {
            // As a plain key it would set the prototype of the object.
            [name] if name.as_str() == "__proto__" => f.write_str("[\"__proto__\"]"),
            [name] if is_plain(name.as_str()) => f.write_str(name.as_str()),
            _ => {
                f.write_char('"')?;
                path_inside(path, f)?;
                f.write_char('"')
            }
        },
    }
}

/// Whether `name` is an ASCII word: a key, or a property after a dot, with no
/// quotes.
fn is_plain(name: &str) -> bool {
    let mut bytes = name.bytes();
    let starts = |b: u8| b.is_ascii_alphabetic() || b == b'_';
    bytes.next().is_some_and(starts) && bytes.all(|b| starts(b) || b.is_ascii_digit())
}

/// Writes the parts of `path` with dots between them, for inside `"`.
fn path_inside(path: &[Name], f: &mut Formatter<'_>) -> fmt::Result {
    for (i, name) in path.iter().enumerate() {
        if i > 0 {
            f.write_char('.')?;
        }
        text_inside(name.as_str(), f)?;
    }
    Ok(())
}

/// Writes `text` for inside `"`: nothing in it ends the string, and what does
/// not show is a code.
fn text_inside(text: &str, out: &mut impl Write) -> fmt::Result {
    for c in text.chars() {
        match c {
            '"' | '\\' => write!(out, "\\{c}")?,
            '\n' => out.write_str("\\n")?,
            '\r' => out.write_str("\\r")?,
            '\t' => out.write_str("\\t")?,
            c if is_hidden(c) => write!(out, "\\u{:04x}", u32::from(c))?,
            c => out.write_char(c)?,
        }
    }
    Ok(())
}

/// `text` as a pattern that matches it and nothing else.
pub(crate) fn regex_quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if "\\^$.|?*+()[]{}".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Writes `source` as a literal, without the flags. Whatever `source` is, the
/// text is one literal: no `/`, `[` or line break in it ends it before its end
/// or takes it further.
fn regex(source: &str, f: &mut Formatter<'_>) -> fmt::Result {
    f.write_char('/')?;
    // `//` and `/*` are comments.
    if source.is_empty() || source.starts_with('*') {
        f.write_str("(?:)")?;
    }
    // A `[` after the last `]` is not closed, and would hold the final `/`.
    let last_close = last_unescaped_bracket(source);
    let mut in_class = false;
    let mut chars = source.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '\\' => match chars.next() {
                None => f.write_str("\\\\")?,
                // The code of the character stands for it with no `\`.
                Some((_, c)) if is_hidden(c) => regex_code(c, f)?,
                Some((_, c)) => write!(f, "\\{c}")?,
            },
            '/' => f.write_str("\\/")?,
            '[' if !in_class && last_close.is_none_or(|close| close < at) => {
                f.write_str("\\[")?;
            }
            c if is_hidden(c) => regex_code(c, f)?,
            c => {
                match c {
                    '[' => in_class = true,
                    ']' => in_class = false,
                    _ => {}
                }
                f.write_char(c)?;
            }
        }
    }
    f.write_char('/')
}

/// Where the last `]` of `source` with no `\` before it is.
fn last_unescaped_bracket(source: &str) -> Option<usize> {
    let mut last = None;
    let mut chars = source.char_indices();
    while let Some((at, c)) = chars.next() {
        match c {
            '\\' => {
                chars.next();
            }
            ']' => last = Some(at),
            _ => {}
        }
    }
    last
}

/// Writes the code of `c` as the server reads it in a pattern. JavaScript only
/// carries the pattern: its own `\u2028` is an error for the server.
fn regex_code(c: char, f: &mut Formatter<'_>) -> fmt::Result {
    match u32::from(c) {
        code @ 0..=0xff => write!(f, "\\x{code:02x}"),
        code => write!(f, "\\x{{{code:x}}}"),
    }
}

/// What `mongosh` reads as its own after `db.`, but for what [`methods`] has and what starts with
/// `_`: the JavaScript of a `SELECT` is shown to be copied there too. The methods of 2.8 and 2.14,
/// and what every object of JavaScript has.
const OF_MONGOSH: &[&str] = &[
    "auth",
    "changeUserPassword",
    "checkMetadataConsistency",
    "cloneCollection",
    "cloneDatabase",
    "commandHelp",
    "constructor",
    "copyDatabase",
    "createEncryptedCollection",
    "createRole",
    "createUser",
    "currentOp",
    "dropAllRoles",
    "dropAllUsers",
    "dropRole",
    "dropUser",
    "fsyncLock",
    "fsyncUnlock",
    "getLastError",
    "getLastErrorObj",
    "getLogComponents",
    "getMongo",
    "getProfilingStatus",
    "getReplicationInfo",
    "getRole",
    "getRoles",
    "getUser",
    "getUsers",
    "grantPrivilegesToRole",
    "grantRolesToRole",
    "grantRolesToUser",
    "hasOwnProperty",
    "hello",
    "help",
    "hostInfo",
    "isMaster",
    "isPrototypeOf",
    "killOp",
    "listCommands",
    "logout",
    "printCollectionStats",
    "printReplicationInfo",
    "printSecondaryReplicationInfo",
    "printShardingStatus",
    "printSlaveReplicationInfo",
    "propertyIsEnumerable",
    "revokePrivilegesFromRole",
    "revokeRolesFromRole",
    "revokeRolesFromUser",
    "rotateCertificates",
    "serverBits",
    "serverBuildInfo",
    "serverCmdLineOpts",
    "serverStatus",
    "setLogLevel",
    "setProfilingLevel",
    "setSecondaryOk",
    "shutdownServer",
    "sql",
    "then",
    "toJSON",
    "toLocaleString",
    "toString",
    "updateRole",
    "updateUser",
    "valueOf",
    "version",
    "watch",
];

/// The collection called `name`, as an expression of the shell: `db.name`, or
/// `db.getCollection("…")` when the name is not a plain word or the shell reads
/// it in its own way.
pub(crate) fn collection(name: &str) -> String {
    let is_of_the_shell = methods::DATABASE.contains(&name)
        || methods::COLLECTION.contains(&name)
        || OF_MONGOSH.contains(&name)
        || name.starts_with('_');
    if is_plain(name) && !is_of_the_shell {
        return format!("db.{name}");
    }
    let mut out = String::from("db.getCollection(\"");
    // Writing to a `String` does not fail.
    let _ = text_inside(name, &mut out);
    out.push_str("\")");
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::TokenKind;

    fn path(parts: &[&str]) -> Vec<Name> {
        let name = |part: &&str| Name::new(part, 0).unwrap();
        parts.iter().map(name).collect()
    }

    fn regex_of(source: &str) -> String {
        Js::Regex {
            source: source.into(),
            ignore_case: false,
        }
        .to_string()
    }

    #[test]
    fn values() {
        for (js, want) in [
            (Js::Null, "null"),
            (Js::Bool(true), "true"),
            (Js::Int(10), "10"),
            (Js::Int(-5), "-5"),
            (Js::Int(1 << 53), "9007199254740992"),
            (Js::Int((1 << 53) + 1), "NumberLong(\"9007199254740993\")"),
            (Js::Int(i64::MIN), "NumberLong(\"-9223372036854775808\")"),
            (Js::Double(1.5), "1.5"),
            (Js::Double(-0.0), "-0.0"),
            (Js::Double(1e300), "1e300"),
            (Js::Double(f64::NEG_INFINITY), "-Infinity"),
            (Js::Double(f64::NAN), "NaN"),
            (Js::Field(path(&["a", "b c", "d\"e"])), r#""$a.b c.d\"e""#),
            (Js::Var("ROOT", vec![]), "\"$$ROOT\""),
            (Js::Var("ROOT", path(&["a", "b"])), "\"$$ROOT.a.b\""),
            (Js::InternalVar("v", 0, vec![]), "\"$$v0\""),
            (Js::InternalVar("v", 12, path(&["a", "b"])), "\"$$v12.a.b\""),
            (
                Js::Call("ObjectId", vec![Js::Str("65".into())]),
                "ObjectId(\"65\")",
            ),
            (Js::Object(vec![]), "{}"),
            (Js::Array(vec![]), "[]"),
        ] {
            assert_eq!(js.to_string(), want);
        }
    }

    #[test]
    fn texts_are_escaped() {
        for (text, want) in [
            ("a'b\"c\\d", r#""a'b\"c\\d""#),
            ("a\nb\r\tc", r#""a\nb\r\tc""#),
            ("\u{0}1", r#""\u00001""#),
            (
                "\u{2028}\u{2029}\u{202e}\u{a0}",
                r#""\u2028\u2029\u202e\u00a0""#,
            ),
            ("ação 🚀 👩‍💻", "\"ação 🚀 👩‍💻\""),
            ("$a ${b} `c` */ //", "\"$a ${b} `c` */ //\""),
        ] {
            assert_eq!(Js::Str(text.into()).to_string(), want);
        }
    }

    #[test]
    fn keys() {
        let key = |key: Key| Js::Object(vec![(key, Js::Int(1))]).to_string();
        for (parts, want) in [
            (&["a"][..], "{a: 1}"),
            (&["a_1", "b"], "{\"a_1.b\": 1}"),
            (&["a-b"], "{\"a-b\": 1}"),
            (&["10"], "{\"10\": 1}"),
            (&["a$b"], "{\"a$b\": 1}"),
            (&["ação"], "{\"ação\": 1}"),
            (&["get"], "{get: 1}"),
            (&["__proto__"], "{[\"__proto__\"]: 1}"),
            (&["__proto__", "a"], "{\"__proto__.a\": 1}"),
            (&["a\": 1}, {\"b"], "{\"a\\\": 1}, {\\\"b\": 1}"),
        ] {
            assert_eq!(key(Key::Path(path(parts))), want);
        }
        assert_eq!(key(Key::Op("$match")), "{$match: 1}");
        assert_eq!(key(Key::Internal("k", 12)), "{k12: 1}");
    }

    #[test]
    fn a_regex_is_one_literal_whatever_its_source_is() {
        for (source, want) in [
            ("^x", "/^x/"),
            ("a/b", r"/a\/b/"),
            (r"a\/b", r"/a\/b/"),
            ("[/]", r"/[\/]/"),
            ("", "/(?:)/"),
            ("*/ f() /*", r"/(?:)*\/ f() \/*/"),
            ("[", r"/\[/"),
            ("[a]]b[c", r"/[a]]b\[c/"),
            ("a\\", r"/a\\/"),
            (r"\]", r"/\]/"),
            (r"[\]", r"/\[\]/"),
            ("a\nb\\\nc\0", r"/a\x0ab\x0ac\x00/"),
            ("\u{2028}\\\u{2029}", r"/\x{2028}\x{2029}/"),
            ("🚀", "/🚀/"),
        ] {
            let written = regex_of(source);
            assert_eq!(written, want);
            let tokens = crate::mongo::tokenize(&written);
            assert_eq!(tokens.len(), 1, "{written}");
            assert_eq!(tokens[0].kind, TokenKind::String, "{written}");
        }
        let ignore_case = Js::Regex {
            source: "x".into(),
            ignore_case: true,
        };
        assert_eq!(ignore_case.to_string(), "/x/i");
        assert_eq!(regex_quote("a.b*[c]\\/"), r"a\.b\*\[c\]\\/");
    }

    #[test]
    fn a_pipeline_is_one_stage_a_line() {
        let stage = |op, js| Js::Object(vec![(Key::Op(op), js)]);
        let inner = Js::Array(vec![Js::Int(1), Js::Str("b".into())]);
        let filter = Js::Object(vec![(Key::Path(path(&["a"])), stage("$in", inner))]);
        let pipeline = Js::Array(vec![stage("$match", filter), stage("$limit", Js::Int(5))]);
        assert_eq!(
            pipeline.to_string(),
            "[\n  {$match: {a: {$in: [1, \"b\"]}}},\n  {$limit: 5}\n]"
        );
    }

    #[test]
    fn only_a_plain_name_is_a_property_of_db() {
        for name in ["pedidos", "a_1", "Pedido", "select"] {
            assert_eq!(collection(name), format!("db.{name}"));
        }
        for name in [
            "app.logs",
            "find",
            "a b",
            "getCollection",
            "then",
            "toString",
            "toJSON",
            "valueOf",
            "a\u{a0}b",
            "ação",
            "2024",
            "a$b",
            "__proto__",
            "",
            // What only `mongosh` has.
            "_name",
            "constructor",
            "version",
            "auth",
            "sql",
        ] {
            let mut inside = String::new();
            text_inside(name, &mut inside).unwrap();
            assert_eq!(collection(name), format!("db.getCollection(\"{inside}\")"));
        }
        assert_eq!(
            collection("a\").drop(); (\""),
            r#"db.getCollection("a\").drop(); (\"")"#
        );
    }
}
