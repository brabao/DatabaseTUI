//! SQL in the scripts of a MongoDB tab: which statements are SQL.
//!
//! A `SELECT` among the statements of a script is read with the rules of SQL
//! ([`Dialect::Mongodb`]) from its first word to a `;`, a blank line or the
//! end of the text. The [lexer](super::lexer) decides that a statement is one
//! with `opens_select` and the splitter follows it, so highlighting and
//! boundaries never disagree.
//!
//! `parse` reads one of those statements into the tree of `ast`, or says with
//! an [`SqlError`] which part of it is not accepted. [`translate`] makes an
//! `aggregate` of the tree: `translate` has the stages and their order, `cond` the
//! conditions, `expr` the values, `group` the aggregates and the groups, `join` the
//! other collections, and `names` what each name is; `js` is what writes the JavaScript,
//! `notes` what to say of the mistakes that give no error, and `nothing` how to know it of an aggregate.

use std::ops::Range;

use crate::i18n::{tr, trf, Msg};
use crate::lang::token::{Token, TokenKind};
use crate::sql::{self, tokenize_statement, Dialect, OpenStatement};

use super::lexer::{
    dash_comment_len, is_blank, is_ident_part, is_ident_start, read_all, slash_comment_len,
};
use super::shell;

pub(crate) mod ast;
mod cond;
mod error;
mod expr;
mod group;
mod join;
pub(crate) mod js;
mod literal;
mod moment;
mod names;
mod notes;
mod nothing;
pub(crate) mod parse;
mod translate;
pub(crate) mod words;

pub(crate) use error::part;
pub use error::{NameFault, SqlError, SqlErrorKind, Wanted};
pub(crate) use names::{is_field_name, is_field_path};
pub use notes::Note;
pub use nothing::Nothing;
pub use translate::{translate, Translation};

/// What a statement of a MongoDB tab is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// JavaScript, or a command of the shell.
    Script,
    /// A `SELECT` (or `WITH`) in SQL.
    Select,
    /// Another statement of SQL, with its first word in uppercase
    /// (`"INSERT"`). It is split and highlighted as JavaScript, which it is
    /// not: it is recognised only to say so when it runs.
    OtherSql(&'static str),
}

/// What `statement` (one statement, as
/// [`split_statements`](super::split_statements) gives it) is. The comments
/// before its first word do not matter.
///
/// A `SELECT` needs something after the word: the word alone, or with
/// comments only, is a script. A person who shows a variable called `select`
/// gets its value, and a `SELECT` just started gets the engine's error.
pub fn kind(statement: &str) -> Kind {
    let code = skip_comments(statement);
    if opens_select(code, 0) {
        return match code_tokens(code).nth(1) {
            Some(_) => Kind::Select,
            None => Kind::Script,
        };
    }
    other_sql(code).map_or(Kind::Script, Kind::OtherSql)
}

/// Whether `text`, of any number of statements, may have a [`Kind`] other than a script when it
/// has only one: by its first word, so that a long script is not split to know that it is one.
pub(crate) fn may_be_sql(text: &str) -> bool {
    let mut code = skip_comments(text);
    // Nothing is between two `;`.
    while let Some(after) = code.strip_prefix(';') {
        code = skip_comments(after);
    }
    let first = first_word(code);
    let mut words = ["SELECT", "WITH"]
        .into_iter()
        .chain(STATEMENTS.iter().map(|(word, _)| *word));
    words.any(|word| first.eq_ignore_ascii_case(word))
}

/// The translation of the `SELECT` that `text` is, or `None` when it is a script. `text` is a
/// statement, and may have the comments and the `;` around it that the AI agent sends. Any other
/// statement of SQL is an error, and so is a `SELECT` that cannot be translated, with its
/// position in `text`.
pub fn read(text: &str) -> Result<Option<Translation>, SqlError> {
    if !may_be_sql(text) {
        return Ok(None);
    }
    // With more than one statement it is a script, which the engine refuses or not.
    let range = match super::split_statements(text).as_slice() {
        [one] => one.clone(),
        _ => 0..text.len(),
    };
    let statement = &text[range.clone()];
    let read = match kind(statement) {
        Kind::Script => return Ok(None),
        Kind::Select => translate(statement),
        Kind::OtherSql(word) => Err(SqlError {
            what: SqlErrorKind::OtherStatement(word),
            // Only comments come before the word.
            at: start_of_code(statement),
        }),
    };
    read.map(Some).map_err(|e| SqlError {
        at: range.start + e.at,
        ..e
    })
}

/// The script that shows `js`, the translation of `statement`: the SQL in `//` comments, and the
/// JavaScript below them. No text of the SQL is out of the comments, so each of its lines ends
/// where JavaScript ends one.
pub fn commented_script(statement: &str, js: &str) -> String {
    let mut out = String::new();
    let sql = statement.replace("\r\n", "\n");
    for line in sql.split(['\n', '\r', '\u{2028}', '\u{2029}']) {
        out.push_str(if line.is_empty() { "//" } else { "// " });
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(js);
    out.push('\n');
    out
}

/// Where the first word of `statement` starts, after the comments before it.
pub(crate) fn start_of_code(statement: &str) -> usize {
    statement.len() - skip_comments(statement).len()
}

/// The word that starts `code`: empty when something else does.
fn first_word(code: &str) -> &str {
    let end = code.find(|c| !is_ident_part(c)).unwrap_or(code.len());
    &code[..end]
}

/// The `SELECT` of the script `text` that the cursor at byte `cut` is in, up to its `;`, a blank
/// line or the end of the text. `None` when that statement is not one: a script, or no statement.
///
/// The whole first line of a statement says what it is, also after the cursor, and nothing
/// after the line of the cursor is read but the statement itself. A cursor after a `SELECT`,
/// with no `;` nor blank line between them, goes on with it. A name just opened with a quote
/// does not take the rest of the text up to the next quote.
pub fn select_at(text: &str, cut: usize) -> Option<Range<usize>> {
    let head = read_all(&text[..line_end(text, cut)]);
    let mut selects = head.selects.iter().rev();
    let select = selects.find(|s| head.tokens[s.start].start < cut)?;
    if let Some(separator) = head.tokens.get(select.end).filter(|t| t.start < cut) {
        let gap = &text[separator.start..cut];
        if separator.kind != TokenKind::Whitespace || gap.matches('\n').count() > 1 {
            return None;
        }
    }
    let start = head.tokens[select.start].start;
    let mut tokens = tokens_of_statement(text, start);
    let opened = tokens.iter().any(|t| {
        let is_name = t.kind == TokenKind::QuotedIdentifier && t.start < cut && cut <= t.end;
        is_name && text[t.start..t.end].contains('\n')
    });
    if opened {
        let rest = &text[cut..];
        let name = rest.find(|c| !is_ident_part(c)).unwrap_or(rest.len());
        tokens = tokens_of_statement(text, cut + name);
    }
    let end = tokens.last().map_or(cut, |t| t.end);
    Some(start..end.max(cut))
}

/// The tokens of the statement of SQL that goes on at byte `from` of `text`, without what ends
/// it.
fn tokens_of_statement(text: &str, from: usize) -> Vec<Token> {
    let mut tokens = Vec::new();
    let open = OpenStatement::default();
    let (_, open) = tokenize_statement(text, from, Dialect::Mongodb, open, &mut tokens);
    if open.is_none() {
        tokens.pop();
    }
    tokens
}

/// What to write instead of `script`, whose syntax the engine refused, when its first words say
/// that it is meant as SQL and the splitter reads it as JavaScript.
pub(crate) fn mistake(script: &str) -> Option<String> {
    // No JavaScript has a name after one of these on the same line. (`delete a` is JavaScript.)
    const WORDS: &[&str] = &[
        "TRUNCATE", "CREATE", "ALTER", "DROP", "EXPLAIN", "INSERT", "GRANT", "REVOKE", "CALL",
        "REPLACE", "START", "USE",
    ];
    // `show users`, `show profile`, `show log` are commands of mongosh.
    const SHOWN: &[&str] = &["TABLES", "COLUMNS", "INDEX", "INDEXES", "CREATE"];
    const CONTINUES: &[&str] = &[
        "FROM", "JOIN", "INNER", "LEFT", "ON", "WHERE", "AND", "OR", "GROUP", "HAVING", "ORDER",
        "LIMIT", "OFFSET", "UNION",
    ];
    let is_in = |list: &[&str], word: &str| list.iter().any(|w| w.eq_ignore_ascii_case(word));
    let code = skip_comments(script);
    if code.starts_with('#') {
        return Some(tr(Msg::SqlHashComment).to_owned());
    }
    let inside = code.trim_start_matches(|c: char| c == '(' || c.is_whitespace());
    if code.starts_with('(') && opens_select(inside, 0) {
        return Some(tr(Msg::SqlParentheses).to_owned());
    }
    let first = first_word(code);
    let after = &code[first.len()..];
    if first.eq_ignore_ascii_case("SELECT") {
        return match after.chars().next().filter(|c| error::is_hidden(*c)) {
            _ if is_separated(after) => None,
            // A no-break space is a blank on the screen.
            Some(odd) => Some(SqlErrorKind::OddCharacter(first.to_owned(), odd).message()),
            None => Some(tr(Msg::SqlSelectSpace).to_owned()),
        };
    }
    let next = skip_blanks_in_line(after);
    if !is_separated(after) || is_operator_word(next) || shell::parse(code).is_some() {
        return None;
    }
    if let Some(command) = shell_command(code) {
        return Some(trf(Msg::SqlShellCommand, &[("command", &command)]));
    }
    let second = first_word(next);
    let is_named = next.starts_with(is_ident_start);
    let is_show = first.eq_ignore_ascii_case("SHOW");
    let word = first.to_ascii_uppercase();
    let instead = |msg| Some(trf(msg, &[("part", &word)]));
    if is_named && is_in(&["DESCRIBE", "DESC"], first) || is_show && is_in(&["COLUMNS"], second) {
        return instead(Msg::SqlInsteadOfDescribe);
    }
    if is_show && is_in(&["INDEX", "INDEXES"], second) {
        return instead(Msg::SqlInsteadOfIndexes);
    }
    if is_named && is_in(WORDS, first) || is_show && is_in(SHOWN, second) {
        return instead(Msg::SqlInsteadOfOther);
    }
    let is_value = next.starts_with(|c: char| is_ident_part(c) || matches!(c, '"' | '`' | '\''));
    if is_value && is_in(CONTINUES, first) {
        return instead(Msg::SqlAfterBlankLine);
    }
    let is_select = is_almost(&word, "SELECT") && (is_value || next.starts_with('*'));
    is_select.then(|| instead(Msg::SqlInsteadOfOther))?
}

/// The [command of the shell](super::shell) that `code`, which is none, is in lowercase:
/// `USE shop`, `SHOW TABLES`.
fn shell_command(code: &str) -> Option<String> {
    let code = code.trim_end_matches(|c: char| c == ';' || c.is_whitespace());
    let first = first_word(code);
    let command = match first.to_ascii_lowercase().as_str() {
        // The case of the name is the person's.
        word @ "use" => format!("{word}{}", &code[first.len()..]),
        "show" => code.to_ascii_lowercase(),
        _ => return None,
    };
    shell::parse(&command).map(|_| part(&command))
}

/// Whether `word` is `other` but for one letter: missing, one more, another one, or two that
/// changed places.
fn is_almost(word: &str, other: &str) -> bool {
    let (mut a, mut b) = (word.as_bytes(), other.as_bytes());
    while let ([x, rest_a @ ..], [y, rest_b @ ..]) = (a, b) {
        if x != y {
            break;
        }
        (a, b) = (rest_a, rest_b);
    }
    while let ([rest_a @ .., x], [rest_b @ .., y]) = (a, b) {
        if x != y {
            break;
        }
        (a, b) = (rest_a, rest_b);
    }
    match (a, b) {
        ([_], [_] | []) | ([], [_]) => true,
        ([a, b], [c, d]) => a == d && b == c,
        _ => false,
    }
}

/// The tokens of code of `text`, read as SQL, with what each reads.
fn code_tokens(text: &str) -> impl Iterator<Item = (TokenKind, &str)> {
    sql::tokenize(text, Dialect::Mongodb)
        .into_iter()
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment))
        .map(|t| (t.kind, &text[t.start..t.end]))
}

/// Whether `text`, where a statement may start, starts with a `--` comment: a
/// `--` with a blank, another `-` or the end of the text after it (`--i` is an
/// operator, and no JavaScript starts with three dashes).
pub(super) fn starts_dash_comment(text: &str) -> bool {
    text.strip_prefix("--").is_some_and(|after| {
        let next = after.chars().next();
        next.is_none_or(|c| c == '-' || c.is_whitespace())
    })
}

/// Whether the word at byte `at` of `src`, where a statement starts, opens a
/// `SELECT`: it is `SELECT` or `WITH`, in any case, and what comes after it
/// on the same line does not make it a name of JavaScript (`select = 1`,
/// `select.x`, `select(x)`, `with (o) {}`).
///
/// The answer is about the line of `at` in `src`: a line that ends right
/// after the word and a blank opens one. So `src` holds that line whole, and
/// is never a text cut at a cursor (`select |= 1` would read as a `SELECT`).
/// To read only part of a text, cut it at [`line_end`], which gives every
/// line before the cut the answer it has in the whole text. (The completion
/// reads the text up to the cursor with a name in the cursor's place: there
/// that name follows the word, as once it is typed.)
pub(crate) fn opens_select(src: &str, at: usize) -> bool {
    let word = |word: &str| {
        let text = src.get(at..at + word.len())?;
        let after = &src[at + word.len()..];
        (text.eq_ignore_ascii_case(word) && !after.starts_with(is_ident_part)).then_some(after)
    };
    let (after, with) = match (word("select"), word("with")) {
        (Some(after), _) => (after, false),
        (_, Some(after)) => (after, true),
        _ => return false,
    };
    if !is_separated(after) {
        return false;
    }
    let rest = skip_blanks_in_line(after);
    if with {
        // JavaScript's `with` takes a `(`: a name after it is SQL.
        return rest.starts_with(|c| is_ident_start(c) || matches!(c, '"' | '`'));
    }
    let mut chars = rest.chars();
    let (first, second) = (chars.next(), chars.next());
    match first {
        None => true,
        // `.5` is a number.
        Some('.') => second.is_some_and(|c| c.is_ascii_digit()),
        // A column, or a sign: not `select ** 2`, `select *= 2`.
        Some('*') => !matches!(second, Some('*' | '=')),
        Some('-') => second != Some('='),
        Some(c) if is_ident_start(c) => !is_operator_word(rest),
        // The rest of what can follow a name in JavaScript.
        Some(c) => !"=,;:?)]}[{/%+<>&|^!\\".contains(c),
    }
}

/// Whether `after`, the text after a word, separates it from the next one in
/// SQL too: with a blank (a no-break space is part of a name there) or a
/// comment.
fn is_separated(after: &str) -> bool {
    after.starts_with(|c: char| c.is_ascii_whitespace() || c == '\u{b}') || after.starts_with("/*")
}

/// The end of the line of byte `at` of `text`, its line break included: how
/// far the text that decides [`opens_select`] for a word on that line goes.
pub(crate) fn line_end(text: &str, at: usize) -> usize {
    text[at..].find('\n').map_or(text.len(), |p| at + p + 1)
}

/// Whether `rest` starts with a word that is an operator of JavaScript.
fn is_operator_word(rest: &str) -> bool {
    let end = rest.find(|c| !is_ident_part(c)).unwrap_or(rest.len());
    matches!(&rest[..end], "in" | "instanceof")
}

/// `text` from its first char on this line that is not blank nor in a
/// comment of SQL (empty when the line has none).
fn skip_blanks_in_line(text: &str) -> &str {
    let mut rest = text;
    loop {
        rest = rest.trim_start_matches(|c: char| c != '\n' && c.is_whitespace());
        if rest.starts_with('\n') || rest.starts_with("--") {
            return "";
        }
        let Some(body) = rest.strip_prefix("/*") else {
            return rest;
        };
        // Read only up to where the comment or the line ends: a line may
        // hold many statements.
        let b = body.as_bytes();
        let stop = (0..b.len()).find(|&i| b[i] == b'\n' || b[i..].starts_with(b"*/"));
        match stop {
            Some(i) if b[i] == b'*' => rest = &body[i + 2..],
            _ => return "",
        }
    }
}

/// `text`, which starts where a statement may, from its first char that is not
/// blank nor in a comment: of JavaScript, or a `--` one.
fn skip_comments(text: &str) -> &str {
    let mut rest = text;
    loop {
        rest = rest.trim_start_matches(is_blank);
        let end = if rest.starts_with("//") {
            Some(slash_comment_len(rest))
        } else if starts_dash_comment(rest) {
            Some(dash_comment_len(rest))
        } else if let Some(body) = rest.strip_prefix("/*") {
            body.find("*/").map(|p| p + 4)
        } else {
            return rest;
        };
        rest = end.map_or("", |end| &rest[end..]);
    }
}

/// The statements of SQL that [`Kind::OtherSql`] names: the first word of each, and the second
/// one, but for the one that has a name there.
const STATEMENTS: &[(&str, &str)] = &[
    ("INSERT", "INTO"),
    ("DELETE", "FROM"),
    ("UPDATE", ""),
    ("CREATE", "TABLE"),
    ("DROP", "TABLE"),
    ("ALTER", "TABLE"),
    ("TRUNCATE", "TABLE"),
    ("EXPLAIN", "SELECT"),
];

/// The first word of `code` when it starts with a statement of SQL other
/// than a `SELECT`. None of them is JavaScript that runs, but for a template
/// with a tag and a blank between them (``update `x` ``).
fn other_sql(code: &str) -> Option<&'static str> {
    let first = first_word(code);
    let &(word, second) = STATEMENTS
        .iter()
        .find(|(word, _)| first.eq_ignore_ascii_case(word))?;
    let mut rest = code_tokens(&code[first.len()..]);
    let mut next = || rest.next().unwrap_or((TokenKind::Unknown, ""));
    let is_name = |kind| {
        matches!(
            kind,
            TokenKind::Identifier | TokenKind::QuotedIdentifier | TokenKind::Keyword
        )
    };
    let found = match word {
        "UPDATE" => {
            // `UPDATE <name> SET`, where the name may have dots. The script
            // splits it where the line ends, so the name may be the last
            // word (but ``update`a` `` is a template with a tag).
            let (kind, name) = next();
            let mut named = is_name(kind) && !is_operator_word(name);
            let mut after = next();
            while named && after.1 == "." {
                named = is_name(next().0);
                after = next();
            }
            let ended = after.1.is_empty() && is_separated(&code[first.len()..]);
            named && (ended || after.1.eq_ignore_ascii_case("SET"))
        }
        // `delete from.x` and `delete from in o` are JavaScript.
        "DELETE" => {
            next().1.eq_ignore_ascii_case(second) && {
                let (kind, name) = next();
                is_name(kind) && !is_operator_word(name)
            }
        }
        _ => next().1.eq_ignore_ascii_case(second),
    };
    found.then_some(word)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_select_opens_unless_the_line_makes_it_a_name() {
        for sql in [
            "select 1",
            "SELECT\n",
            "SELECT\r\n",
            "SELECT * FROM a",
            "Select (a) from b",
            "SELECT/**/a",
            "SELECT 'x'",
            "SELECT -1",
            "SELECT .5",
            "SELECT `a b` FROM c",
            "SELECT \"a\" FROM c",
            "SELECT -- the columns\n a",
            "SELECT /* the\n columns */ a",
            "SELECT /* a */ /* b */ c",
            "SELECT index FROM a",
            "SELECT em_aberto, ação FROM a",
            "SELECT ",
            "WITH x AS (",
            "with \"a\" as",
            "with `a` as",
            "WITH/**/x AS (",
            "WITH RECURSIVE x AS (",
        ] {
            assert!(opens_select(sql, 0), "{sql:?}");
        }
        for js in [
            "select",
            "select;",
            "select ;",
            "select = 1",
            "select == 1",
            "select != 1",
            "select.x",
            "select .x",
            "select\u{a0}* 2",
            "select \u{a0}= 1",
            "select(x)",
            "select[0]",
            "select [0]",
            "select => 1",
            "select, b",
            "select ? a : b",
            "select : for (;;) {}",
            "select + 1",
            "select++",
            "select--",
            "select -= 1",
            "select *= 2",
            "select ** 2",
            "select / 2",
            "select // the variable",
            "select && x",
            "select in o",
            "select instanceof O",
            "select /* c */ = 1",
            "selected x",
            "select_ x",
            "select$ x",
            "sélect x",
            "sel",
            "with (o) {}",
            "with(o)",
            "WITH\n(",
            "with /* c */ (o) {}",
            "with",
            "with ",
            "without x",
            "",
        ] {
            assert!(!opens_select(js, 0), "{js:?}");
        }
        // The word at `at`, which ends its line or not.
        assert!(opens_select("é; select 1", 4));
        assert!(opens_select("select\n= 1", 0), "only its line is read");
    }

    /// Whatever the SQL has, the script is one statement and starts where the JavaScript does.
    #[test]
    fn the_sql_of_a_script_is_all_in_comments() {
        let shown = |sql: &str| commented_script(sql, "db.c.aggregate([])");
        assert_eq!(
            shown("SELECT a -- b\n\nFROM c"),
            "// SELECT a -- b\n//\n// FROM c\ndb.c.aggregate([])\n"
        );
        for end in ["\n", "\r\n", "\r", "\u{2028}", "\u{2029}"] {
            let script = shown(&format!("SELECT 'a{end}x() */ {end}{end}y(' FROM c"));
            assert_eq!(
                script,
                "// SELECT 'a\n// x() */ \n//\n// y(' FROM c\ndb.c.aggregate([])\n"
            );
        }
        for sql in [
            "SELECT 'a\u{85}\u{b}\u{c}x()",
            "/* SELECT",
            "SELECT \\",
            "`${x",
        ] {
            let script = shown(sql);
            let statements = crate::mongo::split_statements(&script);
            let [one] = statements.as_slice() else {
                panic!("{script}: {statements:?}");
            };
            assert_eq!(&script[one.clone()], "db.c.aggregate([])");
        }
    }

    /// Cut at the end of a line, a text gives every line the answer it has
    /// in the whole; cut elsewhere it may not.
    #[test]
    fn the_line_of_the_word_decides() {
        let text = "a()\nselect = 1\nselect 2";
        let cut = text.find("= 1").unwrap();
        assert!(opens_select(&text[..cut], 4), "a cursor's slice: wrong");
        let end = line_end(text, cut);
        assert_eq!(&text[..end], "a()\nselect = 1\n");
        assert!(!opens_select(&text[..end], 4));
        assert_eq!(line_end(text, text.len()), text.len());
    }

    /// The `SELECT` at the `|` of `text`.
    fn select_of(text: &str) -> Option<String> {
        let cut = text.find('|').unwrap();
        let text = text.replacen('|', "", 1);
        select_at(&text, cut).map(|r| text[r].to_string())
    }

    #[test]
    fn the_select_of_the_cursor() {
        for (text, select) in [
            ("SELECT |", "SELECT "),
            ("SELECT a| FROM b", "SELECT a FROM b"),
            ("SEL|ECT a FROM b", "SELECT a FROM b"),
            ("a()\nSELECT a|\nFROM b\n\ndb.c.find()", "SELECT a\nFROM b"),
            ("a(); SELECT a FROM b|; c()", "SELECT a FROM b"),
            ("SELECT 1;SELECT 2 |;SELECT 3", "SELECT 2 "),
            ("SELECT a FROM b\n|", "SELECT a FROM b\n"),
            ("SELECT a FROM b\n|\n\ndb.c", "SELECT a FROM b\n"),
            ("SELECT a FROM b -- c\n|", "SELECT a FROM b -- c\n"),
            (
                "SELECT ';\n\n' AS a, | FROM b; c()",
                "SELECT ';\n\n' AS a,  FROM b",
            ),
            // A name just opened takes no more than itself.
            ("SELECT \"a| FROM b\n\nprint(\"x\")", "SELECT \"a FROM b"),
            (
                "SELECT \"a| FROM b\nWHERE \"c d\" = 1; e()",
                "SELECT \"a FROM b\nWHERE \"c d\" = 1",
            ),
            ("SELECT é.| FROM é", "SELECT é. FROM é"),
        ] {
            assert_eq!(select_of(text).as_deref(), Some(select), "{text:?}");
        }
        for text in [
            "",
            "|SELECT a",
            "SELECT a FROM b;|",
            "SELECT a FROM b\n\n|",
            "SELECT a FROM b\n  \n  |\n",
            "SELECT|",
            // The whole line says that it is a script.
            "select |= 1",
            "select |in o",
            "select.|x",
            "db.select.|",
            "// SELECT |",
            "f(`\nSELECT |`)",
            "db.a.find({b: 'SELECT |'})",
            "db.a.find()\n  .sort(|)\nSELECT 1",
        ] {
            let text = if text.is_empty() { "|" } else { text };
            assert_eq!(select_of(text), None, "{text:?}");
        }
    }

    #[test]
    fn kinds_of_statements() {
        for (statement, word) in [
            ("INSERT INTO a", "INSERT"),
            ("DELETE FROM a", "DELETE"),
            ("delete from \"a b\" where x = 1", "DELETE"),
            ("UPDATE a SET b = 1", "UPDATE"),
            ("UPDATE \"a\" SET", "UPDATE"),
            ("update app.logs.x set y = 2", "UPDATE"),
            ("CREATE TABLE x", "CREATE"),
            ("DROP TABLE x", "DROP"),
            ("ALTER TABLE x", "ALTER"),
            ("TRUNCATE TABLE x", "TRUNCATE"),
            ("EXPLAIN SELECT 1", "EXPLAIN"),
            ("insert /* c */ into a values (1)", "INSERT"),
        ] {
            assert_eq!(kind(statement), Kind::OtherSql(word), "{statement:?}");
            let commented = format!("// SELECT 1\n/* x */ {statement}");
            assert_eq!(kind(&commented), Kind::OtherSql(word), "{commented:?}");
        }
        // Over several lines the script splits them: the first line tells.
        for (text, word) in [
            ("INSERT INTO a\n(b)\nVALUES (1)", "INSERT"),
            ("DELETE FROM a\nWHERE b = 1", "DELETE"),
            ("UPDATE a\nSET b = 1\nWHERE c = 2", "UPDATE"),
            ("UPDATE app.\"b c\"\n-- d\nSET e = 1", "UPDATE"),
            ("UPDATE a -- b\nSET c = 1", "UPDATE"),
            ("UPDATE `a`\nSET c = 1", "UPDATE"),
            ("CREATE TABLE a (\n  b INT\n)", "CREATE"),
            ("DROP TABLE\n  a", "DROP"),
            ("ALTER TABLE a\nADD b INT", "ALTER"),
            ("TRUNCATE TABLE\na", "TRUNCATE"),
            ("EXPLAIN SELECT *\nFROM a", "EXPLAIN"),
        ] {
            let first = crate::mongo::split_statements(text)[0].clone();
            assert_eq!(kind(&text[first]), Kind::OtherSql(word), "{text:?}");
        }
        for select in ["SELECT 1", "with x as (select 1) select * from x"] {
            assert_eq!(kind(select), Kind::Select, "{select:?}");
            let commented = format!("-- c\n/* a = 1 */ // b\n--\n----- d\n// e\u{2028}{select}");
            assert_eq!(kind(&commented), Kind::Select, "{commented:?}");
        }
        for script in [
            "delete a.b",
            "delete from.x",
            "delete from",
            "delete from[0]",
            "delete from in o",
            "update(a)",
            "update a.",
            "update in o",
            "update instanceof O",
            "update in",
            "update`a`",
            "update",
            "DELETE",
            "--i\nselect 1",
            "SELECT",
            "SELECT -- a",
            "select /* a */ -- b\n/* c */",
            "insert = 1",
            "insert",
            "create.table",
            "explain",
            "db.select.find()",
            "select = 1",
            "select",
            "// SELECT 1",
            "/* SELECT 1",
            "use loja",
            "",
        ] {
            assert_eq!(kind(script), Kind::Script, "{script:?}");
        }
    }
}
