//! Statement boundaries and classification.

use std::ops::Range;

use super::{tokenize, Dialect, Token, TokenKind};
use crate::db::types::StatementKind;

/// Splits `src` into statements.
///
/// Statements are separated by `;` outside strings and comments, and by blank
/// lines. Ranges are byte ranges without surrounding whitespace and without the
/// `;`. Segments holding only whitespace and comments are dropped.
///
/// Known limitation: splitting is lexical, so a statement whose body contains
/// `;` (e.g. `CREATE TRIGGER ... BEGIN ...; ...; END`) or a blank line is split
/// into broken pieces. A real parser will handle these in a later milestone.
pub fn split_statements(src: &str, dialect: Dialect) -> Vec<Range<usize>> {
    split_tokens(src, &tokenize(src, dialect))
}

/// [`split_statements`] over tokens already lexed from `src` (all of them,
/// or a run of whole statements; whitespace included, with offsets into
/// `src`), so a caller holding the tokens does not lex the text again.
pub(crate) fn split_tokens(src: &str, tokens: &[Token]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    // Start and end of the significant span of the current segment.
    let mut span: Option<(usize, usize)> = None;
    let mut has_code = false;
    let mut separators = Separators::default();
    for &t in tokens {
        if separators.ends_at(src, t) {
            flush(&mut out, &mut span, &mut has_code);
        } else if t.kind != TokenKind::Whitespace {
            has_code |= t.kind != TokenKind::Comment;
            span = Some((span.map_or(t.start, |(s, _)| s), t.end));
        }
    }
    flush(&mut out, &mut span, &mut has_code);
    out
}

/// Which tokens end a statement: a `;`, and whitespace with two line breaks
/// (a blank line). It takes the tokens of a text in order; a whitespace run
/// may come in pieces, as from a text lexed line by line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Separators {
    /// Whether the last token is whitespace with one line break so far, so
    /// that one more ends the statement.
    line_break: bool,
}

impl Separators {
    /// Whether `t`, the next token of `src`, ends a statement.
    pub(crate) fn ends_at(&mut self, src: &str, t: Token) -> bool {
        let breaks = match t.kind {
            TokenKind::Whitespace => {
                let run = src[t.start..t.end].bytes().filter(|&b| b == b'\n');
                usize::from(self.line_break) + run.count()
            }
            _ => 0,
        };
        self.line_break = breaks == 1;
        breaks >= 2 || t.kind == TokenKind::Semicolon
    }
}

fn flush(out: &mut Vec<Range<usize>>, span: &mut Option<(usize, usize)>, has_code: &mut bool) {
    if let (Some((s, e)), true) = (*span, *has_code) {
        out.push(s..e);
    }
    *span = None;
    *has_code = false;
}

/// Returns the statement the cursor at byte `offset` belongs to.
///
/// A cursor between statements (after a `;` or on a blank line) picks the
/// previous statement, or the next one when there is no previous.
pub fn statement_at(src: &str, offset: usize, dialect: Dialect) -> Option<Range<usize>> {
    let ranges = split_statements(src, dialect);
    let idx = ranges.partition_point(|r| r.start <= offset);
    ranges.into_iter().nth(idx.saturating_sub(1))
}

/// Statement keywords that start the main statement of a `WITH` query.
fn main_kind(word: &str) -> Option<StatementKind> {
    match word {
        "SELECT" | "VALUES" => Some(StatementKind::Select),
        "INSERT" | "REPLACE" => Some(StatementKind::Insert),
        "UPDATE" => Some(StatementKind::Update),
        "DELETE" => Some(StatementKind::Delete),
        _ => None,
    }
}

/// Classifies a statement by its first keyword outside comments, lexing with
/// the rules of `dialect` (so `#` is a comment only in MySQL and backslash
/// escapes apply only in MySQL; with the wrong dialect a CTE can be
/// misclassified, e.g. the Postgres `#>` operator would hide the main
/// statement under MySQL rules).
///
/// `WITH` queries are classified by the first top-level statement keyword after
/// the CTE list, falling back to `Select` when it cannot be found.
pub fn classify(sql: &str, dialect: Dialect) -> StatementKind {
    let mut sig = tokenize(sql, dialect)
        .into_iter()
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment));
    let Some(first) = sig.next() else {
        return StatementKind::Other;
    };
    let word = sql[first.start..first.end].to_ascii_uppercase();
    match word.as_str() {
        "SELECT" | "VALUES" | "SHOW" | "PRAGMA" | "EXPLAIN" => StatementKind::Select,
        "INSERT" | "REPLACE" => StatementKind::Insert,
        "UPDATE" => StatementKind::Update,
        "DELETE" => StatementKind::Delete,
        "CREATE" | "ALTER" | "DROP" | "TRUNCATE" | "RENAME" | "VACUUM" | "REINDEX" | "ANALYZE" => {
            StatementKind::Ddl
        }
        "BEGIN" | "START" | "COMMIT" | "END" | "ROLLBACK" | "SAVEPOINT" | "RELEASE" => {
            StatementKind::Transaction
        }
        "WITH" => classify_with(sql, sig.collect()),
        _ => StatementKind::Other,
    }
}

/// Whether `sql` (lexed with the rules of `dialect`) is already an EXPLAIN:
/// its first keyword outside comments is `EXPLAIN`, `DESCRIBE` or `DESC`,
/// or, under MySQL rules, `ANALYZE` (MariaDB's `ANALYZE <statement>`),
/// unless it is the statistics command (`ANALYZE [NO_WRITE_TO_BINLOG |
/// LOCAL] TABLE`). PostgreSQL's and SQLite's `ANALYZE` only gathers
/// statistics.
pub fn is_explain(sql: &str, dialect: Dialect) -> bool {
    let mut words = tokenize(sql, dialect)
        .into_iter()
        .filter(|t| !matches!(t.kind, TokenKind::Whitespace | TokenKind::Comment))
        .map(|t| sql[t.start..t.end].to_ascii_uppercase());
    match words.next().as_deref() {
        Some("EXPLAIN" | "DESCRIBE" | "DESC") => true,
        Some("ANALYZE") if dialect == Dialect::Mysql => !matches!(
            words.next().as_deref(),
            Some("TABLE" | "NO_WRITE_TO_BINLOG" | "LOCAL")
        ),
        _ => false,
    }
}

/// Classifies a `WITH` query (`rest` holds the significant tokens after
/// `WITH`): the strongest (`Delete` > `Update` > `Insert` > `Select`) of the
/// data-modifying statements at the start of any CTE body, at any nesting
/// depth, and the main statement after the CTE list (`Select` when it
/// cannot be found).
fn classify_with(sql: &str, rest: Vec<super::Token>) -> StatementKind {
    let rank = |k: StatementKind| match k {
        StatementKind::Delete => 3,
        StatementKind::Update => 2,
        StatementKind::Insert => 1,
        _ => 0,
    };
    let mut depth = 0usize;
    let mut prev_open = false;
    let mut strongest: Option<StatementKind> = None;
    let mut main = None;
    for t in rest {
        let text = &sql[t.start..t.end];
        match (t.kind, text) {
            (TokenKind::Punct, "(") => {
                depth += 1;
                prev_open = true;
                continue;
            }
            (TokenKind::Punct, ")") => depth = depth.saturating_sub(1),
            (TokenKind::Keyword, _) => {
                let kind = main_kind(&text.to_ascii_uppercase());
                if depth == 0 {
                    if let Some(k) = kind {
                        main = Some(k);
                        break;
                    }
                } else if prev_open {
                    if let Some(
                        k @ (StatementKind::Delete | StatementKind::Update | StatementKind::Insert),
                    ) = kind
                    {
                        if strongest.is_none_or(|s| rank(k) > rank(s)) {
                            strongest = Some(k);
                        }
                    }
                }
            }
            _ => {}
        }
        prev_open = false;
    }
    let main = main.unwrap_or(StatementKind::Select);
    match strongest {
        Some(k) if rank(k) >= rank(main) => k,
        _ => main,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Dialect; 5] = [
        Dialect::Generic,
        Dialect::Postgres,
        Dialect::Mysql,
        Dialect::Sqlite,
        Dialect::Mongodb,
    ];

    fn at<'a>(src: &'a str, marker: &str, d: Dialect) -> Option<&'a str> {
        let off = src.find(marker).expect("marker present");
        statement_at(src, off, d).map(|r| &src[r])
    }

    fn texts(src: &str, d: Dialect) -> Vec<&str> {
        split_statements(src, d)
            .into_iter()
            .map(|r| &src[r])
            .collect()
    }

    #[test]
    fn tokenize_covers_input_and_tolerates_unterminated() {
        for (src, kind) in [
            ("select 'abc", TokenKind::String),
            ("/* x", TokenKind::Comment),
        ] {
            let toks = tokenize(src, Dialect::Generic);
            let joined: String = toks.iter().map(|t| &src[t.start..t.end]).collect();
            assert_eq!(joined, src);
            assert_eq!(toks.last().expect("tokens").kind, kind);
        }
    }

    #[test]
    fn keywords_case_insensitive() {
        let toks = tokenize("SeLeCt customers", Dialect::Generic);
        assert_eq!(toks[0].kind, TokenKind::Keyword);
        assert_eq!(toks[2].kind, TokenKind::Identifier);
    }

    #[test]
    fn token_kinds() {
        let src = "a.\"b\" `c` 1.5e+3 'x''y' -- c\n<> ; ( #";
        let k = |d| -> Vec<TokenKind> {
            tokenize(src, d)
                .into_iter()
                .filter(|t| t.kind != TokenKind::Whitespace)
                .map(|t| t.kind)
                .collect()
        };
        use TokenKind::*;
        assert_eq!(
            k(Dialect::Mysql),
            [
                Identifier,
                Punct,
                QuotedIdentifier,
                QuotedIdentifier,
                Number,
                String,
                Comment,
                Operator,
                Semicolon,
                Punct,
                Comment
            ]
        );
        assert_eq!(k(Dialect::Generic)[3], Unknown);
    }

    #[test]
    fn keyword_list_is_sorted() {
        assert!(crate::sql::lexer::KEYWORDS.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn semicolon_splits() {
        assert_eq!(
            texts("select 1;\nselect 2;", Dialect::Generic),
            ["select 1", "select 2"]
        );
    }

    #[test]
    fn blank_line_splits() {
        assert_eq!(
            at("select 1\n\nselect 2", "select 2", Dialect::Generic),
            Some("select 2")
        );
        assert_eq!(
            texts("select 1\n  \r\n\nselect 2", Dialect::Generic),
            ["select 1", "select 2"]
        );
    }

    #[test]
    fn blank_line_inside_string_or_comment_does_not_split() {
        assert_eq!(texts("select 'a\n\nb'", Dialect::Generic).len(), 1);
        assert_eq!(texts("select /* a\n\nb */ 1", Dialect::Generic).len(), 1);
    }

    #[test]
    fn semicolon_inside_string_ignored() {
        let src = "select ';' as x; select 2";
        assert_eq!(
            statement_at(src, 3, Dialect::Generic).map(|r| &src[r]),
            Some("select ';' as x")
        );
    }

    #[test]
    fn dollar_quote_postgres() {
        let src = "do $$ begin; end $$; select 1";
        assert_eq!(
            statement_at(src, 2, Dialect::Postgres).map(|r| &src[r]),
            Some("do $$ begin; end $$")
        );
        let src = "do $f$ x; $$ y; $f$; select 1";
        assert_eq!(
            texts(src, Dialect::Postgres),
            ["do $f$ x; $$ y; $f$", "select 1"]
        );
        // Not Postgres: `;` splits.
        assert_eq!(texts("do $$ a; b $$", Dialect::Generic).len(), 2);
    }

    #[test]
    fn cursor_after_semicolon_belongs_to_previous() {
        let src = "select 1;";
        assert_eq!(
            statement_at(src, 9, Dialect::Generic).map(|r| &src[r]),
            Some("select 1")
        );
    }

    #[test]
    fn blank_line_between_picks_previous() {
        let src = "select 1;\n\n\nselect 2";
        let off = src.find('\n').expect("nl") + 2;
        assert_eq!(
            statement_at(src, off, Dialect::Generic).map(|r| &src[r]),
            Some("select 1")
        );
        assert_eq!(statement_at("   \n  ", 2, Dialect::Generic), None);
        assert_eq!(statement_at("", 0, Dialect::Generic), None);
    }

    #[test]
    fn cursor_before_first_statement_picks_next() {
        let src = "\n\nselect 1";
        assert_eq!(statement_at(src, 0, Dialect::Generic), Some(2..src.len()));
    }

    #[test]
    fn multiline_statement() {
        let src = "select a,\n  b\nfrom t\nwhere x = 1;";
        assert_eq!(
            at(src, "from", Dialect::Generic),
            Some("select a,\n  b\nfrom t\nwhere x = 1")
        );
    }

    #[test]
    fn utf8_offsets() {
        let src = "select 'ção';select 2";
        assert_eq!(at(src, "2", Dialect::Generic), Some("select 2"));
        // Offset inside a multi-byte char must not panic.
        let inside = src.find('ç').expect("c") + 1;
        assert_eq!(
            statement_at(src, inside, Dialect::Generic).map(|r| &src[r]),
            Some("select 'ção'")
        );
    }

    #[test]
    fn comment_only_segments_are_dropped() {
        assert_eq!(texts("-- hi\n\nselect 1", Dialect::Generic), ["select 1"]);
        assert_eq!(texts("select 1; -- tail", Dialect::Generic), ["select 1"]);
    }

    #[test]
    fn mysql_hash_comment_and_backslash_escape() {
        assert_eq!(
            texts("select 1 # a;b\n; select 2", Dialect::Mysql),
            ["select 1 # a;b", "select 2"]
        );
        let src = r"select 'a\';b'; select 2";
        assert_eq!(texts(src, Dialect::Mysql), [r"select 'a\';b'", "select 2"]);
        assert_eq!(texts(src, Dialect::Generic)[0], r"select 'a\'");
    }

    #[test]
    fn every_prefix_tokenizes_without_panic() {
        let tricky = "sel\u{e7}\u{e3}o 'a''b\u{e7}' \"q\u{e9}\" `x` /* c\u{e7} */ -- \u{1f600}\n# \u{e7}\n\
                      $tag$ \u{e7}; $tag$ $$x$$ $1 1.5e+3 0x1F .5 <> ; \u{e7}\u{e7} \u{1f600} \u{a0}\r\n\n; @ ? [ ] { }";
        for d in ALL {
            for end in 0..=tricky.len() {
                if !tricky.is_char_boundary(end) {
                    continue;
                }
                let s = &tricky[..end];
                let toks = tokenize(s, d);
                let mut pos = 0;
                for t in &toks {
                    assert_eq!(t.start, pos);
                    assert!(t.end > t.start);
                    assert!(s.is_char_boundary(t.end));
                    pos = t.end;
                }
                assert_eq!(pos, s.len());
                for r in split_statements(s, d) {
                    assert!(r.start < r.end && r.end <= s.len());
                    assert!(s.is_char_boundary(r.start) && s.is_char_boundary(r.end));
                    assert_eq!(&s[r.clone()], s[r.clone()].trim_start());
                }
                for off in 0..=s.len() + 1 {
                    let _ = statement_at(s, off, d);
                }
                let _ = classify(s, d);
            }
        }
    }

    #[test]
    fn classify_cases() {
        assert_eq!(
            classify("  -- c\nUPDATE t set a=1", Dialect::Generic),
            StatementKind::Update
        );
        assert_eq!(
            classify("with x as (select 1) select * from x", Dialect::Generic),
            StatementKind::Select
        );
        assert_eq!(
            classify("drop table t", Dialect::Generic),
            StatementKind::Ddl
        );
        assert_eq!(
            classify("begin", Dialect::Generic),
            StatementKind::Transaction
        );
    }

    #[test]
    fn classify_skips_comments_and_covers_keywords() {
        assert_eq!(
            classify("  -- hi\n /* x */ select 1", Dialect::Generic),
            StatementKind::Select
        );
        assert_eq!(
            classify("UPDATE t SET a=1", Dialect::Generic),
            StatementKind::Update
        );
        assert_eq!(
            classify("create table t(a)", Dialect::Generic),
            StatementKind::Ddl
        );
        assert_eq!(
            classify("BEGIN", Dialect::Generic),
            StatementKind::Transaction
        );
        assert_eq!(classify("foo", Dialect::Generic), StatementKind::Other);
        assert_eq!(classify("", Dialect::Generic), StatementKind::Other);
        for (s, k) in [
            ("show tables", StatementKind::Select),
            ("values (1)", StatementKind::Select),
            ("pragma x", StatementKind::Select),
            ("explain select 1", StatementKind::Select),
            ("replace into t values (1)", StatementKind::Insert),
            ("delete from t", StatementKind::Delete),
            ("truncate t", StatementKind::Ddl),
            ("rename table a to b", StatementKind::Ddl),
            ("vacuum", StatementKind::Ddl),
            ("reindex", StatementKind::Ddl),
            ("analyze", StatementKind::Ddl),
            ("start transaction", StatementKind::Transaction),
            ("end", StatementKind::Transaction),
            ("release s", StatementKind::Transaction),
            ("grant all", StatementKind::Other),
        ] {
            assert_eq!(classify(s, Dialect::Generic), k, "{s}");
        }
    }

    #[test]
    fn classify_resolves_cte_main_statement() {
        for (s, k) in [
            ("with x as (select 1) delete from t", StatementKind::Delete),
            ("with x as (select 1) insert into t select * from x", StatementKind::Insert),
            ("with x as (select 1) update t set a=1", StatementKind::Update),
            ("WITH RECURSIVE x(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM x), y AS NOT MATERIALIZED (select ')') DELETE FROM t", StatementKind::Delete),
            ("with x as (select 'delete (') values (1)", StatementKind::Select),
            ("with x as (select 1", StatementKind::Select),
            ("with", StatementKind::Select),
            // A data-modifying CTE wins over the main statement.
            ("with x as (delete from t returning *) select * from x", StatementKind::Delete),
        ] {
            assert_eq!(classify(s, Dialect::Generic), k, "{s}");
        }
    }

    #[test]
    fn classify_is_dialect_aware() {
        let pg = Dialect::Postgres;
        assert_eq!(
            classify("with x as (select a #> '{b}' from t) delete from t", pg),
            StatementKind::Delete
        );
        assert_eq!(
            classify(r"with x as (select 'a\') delete from t", pg),
            StatementKind::Delete
        );
        assert_eq!(
            classify(r"with x as (select 'a\') delete from t", Dialect::Sqlite),
            StatementKind::Delete
        );
        assert_eq!(classify("# x\nselect 1", pg), StatementKind::Other);
        assert_eq!(
            classify("# x\nselect 1", Dialect::Mysql),
            StatementKind::Select
        );
    }

    #[test]
    fn classify_data_modifying_cte() {
        use StatementKind::*;
        for (sql, want) in [
            ("WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d", Delete),
            (
                "WITH u AS (UPDATE t SET a=1 RETURNING *), i AS (INSERT INTO l SELECT * FROM u) SELECT 1",
                Update,
            ),
            ("WITH x AS (SELECT 1) SELECT * FROM x", Select),
            ("WITH x AS (SELECT 1) DELETE FROM t", Delete),
            ("WITH a AS (WITH d AS (DELETE FROM t RETURNING *) SELECT * FROM d) SELECT 1", Delete),
            ("WITH x AS (SELECT replace(a, 'b', 'c') FROM t) SELECT * FROM x", Select),
            // The stronger of the CTE writes and the main statement.
            ("WITH i AS (INSERT INTO l VALUES (1) RETURNING *) DELETE FROM t", Delete),
            ("WITH i AS (INSERT INTO l VALUES (1) RETURNING *) UPDATE t SET a = 1", Update),
            ("WITH u AS (UPDATE t SET a = 1 RETURNING *) DELETE FROM l", Delete),
            ("WITH d AS (DELETE FROM t RETURNING *) INSERT INTO l SELECT * FROM d", Delete),
            ("WITH d AS (DELETE FROM t RETURNING *) UPDATE l SET a = 1", Delete),
            ("WITH i AS (INSERT INTO l VALUES (1) RETURNING *) INSERT INTO m SELECT 1", Insert),
        ] {
            assert_eq!(classify(sql, Dialect::Postgres), want, "{sql}");
        }
    }

    #[test]
    fn is_explain_cases() {
        for (sql, dialect, want) in [
            ("explain select 1", Dialect::Postgres, true),
            ("  -- c\nEXPLAIN ANALYZE select 1", Dialect::Postgres, true),
            ("DESCRIBE t", Dialect::Mysql, true),
            ("desc select 1", Dialect::Mysql, true),
            // MariaDB's ANALYZE statement explains and runs.
            ("analyze select 1", Dialect::Mysql, true),
            ("/* x */ ANALYZE format=json select 1", Dialect::Mysql, true),
            // MySQL's statistics command is not an EXPLAIN.
            ("analyze table t", Dialect::Mysql, false),
            ("analyze no_write_to_binlog table t", Dialect::Mysql, false),
            ("analyze local table t", Dialect::Mysql, false),
            // PostgreSQL's ANALYZE gathers statistics.
            ("analyze t", Dialect::Postgres, false),
            ("analyze select 1", Dialect::Postgres, false),
            ("select 1", Dialect::Postgres, false),
            ("select explain from t", Dialect::Mysql, false),
            ("", Dialect::Sqlite, false),
        ] {
            assert_eq!(is_explain(sql, dialect), want, "{sql:?} {dialect:?}");
        }
    }
}
