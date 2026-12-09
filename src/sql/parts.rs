//! The nested parts of a statement that can run alone: its parenthesized
//! subqueries and its CTE bodies (the "run subquery" chooser of the Run).

use std::ops::Range;

use super::{tokenize, Dialect, Token, TokenKind};

/// A nested piece of a statement that can run alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    /// Byte range in the statement text, without the parentheses and the
    /// whitespace at its ends.
    pub range: Range<usize>,
    /// The CTE's name when the part is a CTE body.
    pub cte: Option<String>,
}

/// The parts of `sql` around byte `cursor`, innermost first. The whole
/// statement is not among them, and neither is a part whose range covers
/// all of `sql`'s trimmed text.
pub fn parts_at(sql: &str, cursor: usize, dialect: Dialect) -> Vec<Part> {
    let tokens = tokenize(sql, dialect);
    let trimmed = (sql.len() - sql.trim_start().len())..sql.trim_end().len();
    // Where the statement's last significant token ends.
    let last = tokens
        .iter()
        .rev()
        .find(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment))
        .map(|t| t.end);
    let mut found: Vec<Group> = groups(sql, &tokens)
        .into_iter()
        .filter(|g| g.region.start <= cursor && cursor < g.region.end)
        // On the statement's last `)` counts as after it: vim's normal mode
        // leaves the cursor there once the query is typed.
        .filter(|g| !(cursor + 1 == g.region.end && Some(g.region.end) == last))
        .filter(|g| g.cte.is_some() || g.query)
        .filter(|g| g.outer != trimmed)
        .collect();
    found.sort_by_key(|g| g.region.len());
    found
        .into_iter()
        .map(|g| Part {
            range: g.inner,
            cte: g.cte,
        })
        .collect()
}

/// A closed `( … )` group of a statement.
struct Group {
    /// From the `(` (a CTE: from its name) to right after the `)`: the
    /// cursor picks the group from on its first char to on the `)` (right
    /// after it is outside, so a query typed up to its last `)` runs whole).
    region: Range<usize>,
    /// From the `(` to right after the `)`.
    outer: Range<usize>,
    /// Between the parentheses, without whitespace at the ends.
    inner: Range<usize>,
    /// Whether its first significant token is `SELECT`, `WITH` or `VALUES`.
    query: bool,
    /// The name of the CTE whose body it is.
    cte: Option<String>,
}

/// A significant item of one nesting level: a token, or a closed group
/// within it (one item however long).
#[derive(Clone, Copy)]
enum Item {
    Token(Token),
    Group,
}

/// One nesting level being read: the text between a `(` and its `)` (or
/// the whole statement).
#[derive(Default)]
struct Level {
    /// Byte offset of the `(` (unused for the statement).
    open: usize,
    /// Index of the first token after the `(`.
    first_token: usize,
    /// The CTE this level is the body of: its name and where it starts.
    cte: Option<(String, usize)>,
    /// The level's significant items so far.
    items: Vec<Item>,
    /// Whether the level is in the CTE list of a `WITH`.
    in_with: bool,
    /// Whether the last item closed a CTE body (a `,` keeps the list
    /// going, anything else ends it).
    after_cte: bool,
}

/// Every closed group of `sql`, from its tokens.
fn groups(sql: &str, tokens: &[Token]) -> Vec<Group> {
    let word = |t: &Token| sql[t.start..t.end].to_ascii_uppercase();
    let mut out = Vec::new();
    let mut levels = vec![Level::default()];
    for (i, t) in tokens.iter().enumerate() {
        if matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment) {
            continue;
        }
        let text = &sql[t.start..t.end];
        let level = levels.last_mut().expect("the statement's level");
        if level.after_cte {
            level.after_cte = false;
            level.in_with = text == ",";
        }
        if t.kind == TokenKind::Punct && text == "(" {
            let cte = cte_name(sql, level, &word);
            levels.push(Level {
                open: t.start,
                first_token: i + 1,
                cte,
                ..Level::default()
            });
            continue;
        }
        if t.kind == TokenKind::Punct && text == ")" {
            if levels.len() == 1 {
                // An unmatched `)`: nothing to close.
                continue;
            }
            let closed = levels.pop().expect("a group's level");
            let inside = &tokens[closed.first_token..i];
            let first = inside.iter().find(|t| t.kind != TokenKind::Whitespace);
            let last = inside
                .iter()
                .rev()
                .find(|t| t.kind != TokenKind::Whitespace);
            let query = closed.items.first().is_some_and(|it| {
                matches!(it, Item::Token(t)
                    if matches!(word(t).as_str(), "SELECT" | "WITH" | "VALUES"))
            });
            let outer = closed.open..t.end;
            if let (Some(first), Some(last)) = (first, last) {
                let (cte, start) = match closed.cte {
                    Some((name, start)) => (Some(name), start),
                    None => (None, closed.open),
                };
                out.push(Group {
                    region: start..t.end,
                    outer,
                    inner: first.start..last.end,
                    query,
                    cte: cte.clone(),
                });
                let level = levels.last_mut().expect("the enclosing level");
                level.items.push(Item::Group);
                level.after_cte = cte.is_some();
            } else {
                levels
                    .last_mut()
                    .expect("the enclosing level")
                    .items
                    .push(Item::Group);
            }
            continue;
        }
        if matches!(t.kind, TokenKind::Keyword | TokenKind::Identifier) && word(t) == "WITH" {
            level.in_with = true;
        }
        level.items.push(Item::Token(*t));
    }
    out
}

/// The CTE whose body a `(` that comes after `level`'s items opens, if it
/// does: its name and where the name starts. The items end
/// `name [ (columns) ] AS [ [NOT] MATERIALIZED ]`, with `WITH`,
/// `RECURSIVE` or a `,` of the `WITH` list before the name.
fn cte_name(sql: &str, level: &Level, word: &impl Fn(&Token) -> String) -> Option<(String, usize)> {
    if !level.in_with {
        return None;
    }
    let mut items = level.items.iter().rev().peekable();
    let is_word = |it: Option<&&Item>, w: &str| matches!(it, Some(Item::Token(t)) if word(t) == w);
    if is_word(items.peek(), "MATERIALIZED") {
        items.next();
        if is_word(items.peek(), "NOT") {
            items.next();
        }
    }
    if !is_word(items.peek(), "AS") {
        return None;
    }
    items.next();
    if matches!(items.peek(), Some(Item::Group)) {
        items.next();
    }
    let Some(Item::Token(name)) = items.next() else {
        return None;
    };
    if !matches!(
        name.kind,
        TokenKind::Identifier | TokenKind::QuotedIdentifier | TokenKind::Keyword
    ) {
        return None;
    }
    let before = match items.next() {
        Some(Item::Token(t)) => word(t),
        _ => return None,
    };
    if !matches!(before.as_str(), "WITH" | "RECURSIVE" | ",") {
        return None;
    }
    Some((sql[name.start..name.end].to_string(), name.start))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The parts around the `|` of `marked` (removed first): each one's CTE
    /// name and text.
    fn texts(marked: &str) -> Vec<(Option<String>, String)> {
        let at = marked.find('|').expect("a | marks the cursor");
        let sql = marked.replacen('|', "", 1);
        parts_at(&sql, at, Dialect::Postgres)
            .into_iter()
            .map(|p| (p.cte, sql[p.range].to_string()))
            .collect()
    }

    fn plain(s: &str) -> (Option<String>, String) {
        (None, s.to_string())
    }

    fn cte(name: &str, s: &str) -> (Option<String>, String) {
        (Some(name.to_string()), s.to_string())
    }

    #[test]
    fn from_subquery() {
        assert_eq!(
            texts("select * from (select |a from t) x"),
            [plain("select a from t")]
        );
    }

    #[test]
    fn nested() {
        assert_eq!(
            texts("select * from (select * from (select |1) y) x"),
            [plain("select 1"), plain("select * from (select 1) y")]
        );
    }

    #[test]
    fn in_and_exists() {
        assert_eq!(
            texts("select 1 from t where id in (select |id from u)"),
            [plain("select id from u")]
        );
        assert_eq!(
            texts("select 1 from t where exists (\n  SELECT |1\n)"),
            [plain("SELECT 1")]
        );
    }

    #[test]
    fn cte_body_and_name() {
        let sql = "with a as (select 1), b as (select |x from a) select * from b";
        assert_eq!(texts(sql), [cte("b", "select x from a")]);
        let on_name = "with a as (select 1), b| as (select x from a) select * from b";
        assert_eq!(texts(on_name), [cte("b", "select x from a")]);
        let first = "with |a as (select 1), b as (select x from a) select * from b";
        assert_eq!(texts(first), [cte("a", "select 1")]);
        let main = "with a as (select 1), b as (select x from a) |select * from b";
        assert_eq!(texts(main), []);
    }

    #[test]
    fn cte_recursive_columns_and_materialized() {
        assert_eq!(
            texts("with a(x) as not materialized (select |1) select 1"),
            [cte("a", "select 1")]
        );
        assert_eq!(
            texts("WITH RECURSIVE r (n) AS MATERIALIZED (VALUES (|1)) SELECT * FROM r"),
            [cte("r", "VALUES (1)")]
        );
    }

    #[test]
    fn cte_dml_body() {
        assert_eq!(
            texts("with d as (delete from t returning |id) select * from d"),
            [cte("d", "delete from t returning id")]
        );
    }

    #[test]
    fn with_inside_subquery() {
        assert_eq!(
            texts("select * from (with c as (select |1) select * from c) z"),
            [
                cte("c", "select 1"),
                plain("with c as (select 1) select * from c")
            ]
        );
    }

    #[test]
    fn cursor_on_parens() {
        assert_eq!(texts("select * from |(select 1) x"), [plain("select 1")]);
        assert_eq!(texts("select * from (select 1|) x"), [plain("select 1")]);
        // Right after the `)` is outside: a query typed up to its last `)`
        // runs whole.
        assert_eq!(texts("select * from (select 1)| x"), []);
        assert_eq!(texts("select 1 where 1 in (select 1)|"), []);
        // On the statement's last `)` is outside too: vim's normal mode
        // leaves the cursor there after typing the query.
        assert_eq!(texts("select 1 where 1 in (select 1|)"), []);
        assert_eq!(texts("select 1 where 1 in (select 1|) -- c"), []);
        assert_eq!(
            texts("select (select (select 1|)) x"),
            [plain("select 1"), plain("select (select 1)")]
        );
        assert_eq!(texts("select * from (select 1) |x"), []);
    }

    #[test]
    fn not_parts() {
        assert_eq!(texts("select count(|x) from t"), []);
        assert_eq!(texts("select 1 from t where id in (1,|2)"), []);
        assert_eq!(texts("insert into t (|a) values (1)"), []);
    }

    #[test]
    fn subquery_inside_other_groups() {
        assert_eq!(
            texts("select coalesce((select |max(x) from t), 0)"),
            [plain("select max(x) from t")]
        );
    }

    #[test]
    fn strings_and_comments() {
        assert_eq!(texts("select '(select |1)' from t"), []);
        assert_eq!(texts("select 1 -- (select |1)\nfrom t"), []);
        assert_eq!(
            texts("select * from ( /* c */ select |1) x"),
            [plain("/* c */ select 1")]
        );
    }

    #[test]
    fn double_paren() {
        assert_eq!(
            texts("select * from ((select |1) union (select 2)) u"),
            [plain("select 1")]
        );
    }

    #[test]
    fn main_query_after_ctes_is_not_a_cte() {
        assert_eq!(
            texts("with a as (select 1) select * from t where y in (select |1)"),
            [plain("select 1")]
        );
        assert_eq!(texts("select x as (select |1)"), [plain("select 1")]);
    }

    #[test]
    fn whole_statement_is_not_repeated() {
        assert_eq!(texts("(select |1)"), []);
        assert_eq!(texts("  (select |1)  "), []);
    }

    #[test]
    fn unbalanced_text() {
        assert_eq!(texts("select * from (select |1"), []);
        assert_eq!(texts("select * from (select |1))"), [plain("select 1")]);
        assert_eq!(texts("select |1)"), []);
    }

    #[test]
    fn multibyte_offsets() {
        assert_eq!(texts("select 'ação', (select |'é')"), [plain("select 'é'")]);
    }

    #[test]
    fn mysql_rules() {
        let sql = "select * from (select 1 # (select\n) x";
        let at = sql.find("1").unwrap();
        let parts = parts_at(sql, at, Dialect::Mysql);
        assert_eq!(parts.len(), 1);
        assert_eq!(&sql[parts[0].range.clone()], "select 1 # (select");
    }
}
