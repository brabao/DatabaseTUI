//! Dialect-specific rules: when an identifier needs quotes and how to
//! quote it, the reserved words, and the keywords and built-in functions
//! offered by completion.

use std::borrow::Cow;
use std::sync::LazyLock;

use crate::mongo::sql::words as mongodb;
use crate::sql::Dialect;

mod words;

use self::words::{
    GENERIC_FUNCTIONS, GENERIC_KEYWORDS, MONGODB_KEYWORDS, MYSQL_FUNCTIONS, MYSQL_KEYWORDS,
    MYSQL_RESERVED, PG_FUNCTIONS, PG_KEYWORDS, PG_RESERVED, SQLITE_FUNCTIONS, SQLITE_KEYWORDS,
    SQLITE_RESERVED,
};

/// The functions of the reader of a MongoDB tab's `SELECT`, in lowercase as the ones of the
/// other dialects, but for the names that the shell writes in both cases (`ObjectId`).
static MONGODB_FUNCTIONS: LazyLock<Vec<(&'static str, &'static str)>> = LazyLock::new(|| {
    let offered = mongodb::FUNCTIONS.iter().map(|f| {
        let name: &'static str = match f.name.bytes().any(|b| b.is_ascii_lowercase()) {
            true => f.name,
            false => f.name.to_ascii_lowercase().leak(),
        };
        (name, f.args)
    });
    offered.collect()
});

/// Longer than any reserved word.
const MAX_RESERVED_LEN: usize = 32;

/// Whether `word` is reserved in dialect `d`, without case: PostgreSQL's
/// reserved key words, MySQL's (and MariaDB's) reserved words, SQLite's
/// keywords; for [`Dialect::Generic`], those of PostgreSQL or MySQL; for
/// [`Dialect::Mongodb`], those of the reader of its statements. A
/// reserved word needs quotes to be read as a name.
pub fn is_reserved(word: &str, d: Dialect) -> bool {
    // Not reserved: skip the allocation.
    if word.len() > MAX_RESERVED_LEN {
        return false;
    }
    let upper = word.to_ascii_uppercase();
    let found = |list: &[&str]| list.binary_search(&upper.as_str()).is_ok();
    match d {
        Dialect::Postgres => found(PG_RESERVED),
        Dialect::Mysql => found(MYSQL_RESERVED),
        Dialect::Sqlite => found(SQLITE_RESERVED),
        Dialect::Generic => found(PG_RESERVED) || found(MYSQL_RESERVED),
        Dialect::Mongodb => mongodb::is_reserved(&upper),
    }
}

/// The keywords completion offers in dialect `d`, uppercase, some of
/// several words (`GROUP BY`, `LEFT JOIN`): the clauses the analyzer knows,
/// operators and the most used statements.
pub fn keywords(d: Dialect) -> &'static [&'static str] {
    match d {
        Dialect::Generic => GENERIC_KEYWORDS,
        Dialect::Postgres => PG_KEYWORDS,
        Dialect::Mysql => MYSQL_KEYWORDS,
        Dialect::Sqlite => SQLITE_KEYWORDS,
        Dialect::Mongodb => MONGODB_KEYWORDS,
    }
}

/// The built-in functions completion offers in dialect `d`, as (name,
/// arguments): aggregates, text, date, JSON, conditionals and window
/// functions.
pub fn functions(d: Dialect) -> &'static [(&'static str, &'static str)] {
    match d {
        Dialect::Generic => GENERIC_FUNCTIONS,
        Dialect::Postgres => PG_FUNCTIONS,
        Dialect::Mysql => MYSQL_FUNCTIONS,
        Dialect::Sqlite => SQLITE_FUNCTIONS,
        Dialect::Mongodb => &MONGODB_FUNCTIONS,
    }
}

/// Whether `name` needs quotes in dialect `d` to be read back as itself:
/// when it is empty, starts with a digit, is reserved in `d` (see
/// [`is_reserved`]), is a function of [`Dialect::Mongodb`] called without
/// parentheses (`current_date`) or has a character outside `[a-z0-9_]`. Uppercase letters need quotes in
/// [`Dialect::Postgres`] and [`Dialect::Generic`] (which fold unquoted
/// names), not in [`Dialect::Mysql`], [`Dialect::Sqlite`] nor
/// [`Dialect::Mongodb`].
pub fn needs_quotes(name: &str, d: Dialect) -> bool {
    let upper_ok = matches!(d, Dialect::Mysql | Dialect::Sqlite | Dialect::Mongodb);
    let plain = |b: u8| {
        b.is_ascii_lowercase()
            || b.is_ascii_digit()
            || b == b'_'
            || (upper_ok && b.is_ascii_uppercase())
    };
    match name.as_bytes().first() {
        None => true,
        Some(b) if b.is_ascii_digit() => true,
        _ if !name.bytes().all(plain) => true,
        _ if d == Dialect::Mongodb => mongodb::is_no_field(name),
        _ => is_reserved(name, d),
    }
}

/// Whether `name` needs quotes after a dot in a `SELECT` of a MongoDB script, where no word is
/// reserved.
pub(super) fn needs_quotes_after_dot(name: &str) -> bool {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    name.starts_with(|c: char| c.is_ascii_digit()) || name.is_empty() || !name.bytes().all(plain)
}

/// `name` as written in dialect `d`: unchanged when it needs no quotes (see
/// [`needs_quotes`]), else between `"` ([`Dialect::Postgres`],
/// [`Dialect::Sqlite`], [`Dialect::Mongodb`], [`Dialect::Generic`]) or `` ` `` ([`Dialect::Mysql`]),
/// with that quote doubled inside.
pub fn quote_ident(name: &str, d: Dialect) -> Cow<'_, str> {
    if !needs_quotes(name, d) {
        return Cow::Borrowed(name);
    }
    let quote = match d {
        Dialect::Mysql => '`',
        Dialect::Postgres | Dialect::Sqlite | Dialect::Mongodb | Dialect::Generic => '"',
    };
    Cow::Owned(quote_with(name, quote))
}

/// `name` between `quote`, with `quote` doubled inside, whether or not it
/// needs quotes.
pub fn quote_with(name: &str, quote: char) -> String {
    let mut s = String::with_capacity(name.len() + 2);
    s.push(quote);
    for c in name.chars() {
        if c == quote {
            s.push(quote);
        }
        s.push(c);
    }
    s.push(quote);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes() {
        let pg = Dialect::Postgres;
        assert_eq!(quote_ident("Pedido", pg), "\"Pedido\"");
        assert_eq!(quote_ident("order", pg), "\"order\"");
        assert_eq!(quote_ident("ORDER", pg), "\"ORDER\"");
        assert_eq!(quote_ident("ação", pg), "\"ação\"");
        assert_eq!(quote_ident("my table", pg), "\"my table\"");
        assert_eq!(quote_ident("a\"b", pg), "\"a\"\"b\"");
        assert_eq!(quote_ident("1st", pg), "\"1st\"");
        assert_eq!(quote_ident("", pg), "\"\"");
        assert_eq!(quote_ident("customer_id2", pg), "customer_id2");
        assert!(matches!(quote_ident("orders", pg), Cow::Borrowed(_)));

        let my = Dialect::Mysql;
        assert_eq!(quote_ident("order", my), "`order`");
        assert_eq!(quote_ident("Pedido", my), "Pedido");
        assert_eq!(quote_ident("a`b", my), "`a``b`");
        assert_eq!(quote_ident("a\"b", my), "`a\"b`");
        assert_eq!(quote_ident("my table", my), "`my table`");

        assert_eq!(quote_ident("Pedido", Dialect::Sqlite), "Pedido");
        assert_eq!(quote_ident("order", Dialect::Sqlite), "\"order\"");
        assert_eq!(quote_ident("Pedido", Dialect::Generic), "\"Pedido\"");

        assert_eq!(quote_ident("Pedido", Dialect::Mongodb), "Pedido");
        assert_eq!(quote_ident("order", Dialect::Mongodb), "\"order\"");
    }

    #[test]
    fn needs_quotes_rules() {
        for d in [
            Dialect::Generic,
            Dialect::Postgres,
            Dialect::Mysql,
            Dialect::Sqlite,
            Dialect::Mongodb,
        ] {
            assert!(needs_quotes("", d));
            assert!(needs_quotes("select", d));
            assert!(needs_quotes("9lives", d));
            assert!(needs_quotes("a-b", d));
            assert!(needs_quotes("ação", d));
            assert!(!needs_quotes("_tmp9", d));
        }
        assert!(needs_quotes("Pedido", Dialect::Postgres));
        assert!(needs_quotes("Pedido", Dialect::Generic));
        assert!(!needs_quotes("Pedido", Dialect::Mysql));
        assert!(!needs_quotes("Pedido", Dialect::Sqlite));
        assert!(!needs_quotes("Pedido", Dialect::Mongodb));
    }

    const ALL: [Dialect; 5] = [
        Dialect::Generic,
        Dialect::Postgres,
        Dialect::Mysql,
        Dialect::Sqlite,
        Dialect::Mongodb,
    ];

    #[test]
    fn reserved_words_per_dialect() {
        // PostgreSQL reserves `user`; MySQL does not.
        assert_eq!(quote_ident("user", Dialect::Postgres), "\"user\"");
        assert_eq!(quote_ident("USER", Dialect::Mysql), "USER");
        assert_eq!(quote_ident("user", Dialect::Mysql), "user");
        // MySQL reserves `rank`; PostgreSQL does not.
        assert_eq!(quote_ident("rank", Dialect::Mysql), "`rank`");
        assert_eq!(quote_ident("rank", Dialect::Postgres), "rank");
        // Generic is the union of both.
        assert_eq!(quote_ident("user", Dialect::Generic), "\"user\"");
        assert_eq!(quote_ident("rank", Dialect::Generic), "\"rank\"");
        // SQLite reserves its own keywords (`autoincrement`, `notnull`)…
        let lite = Dialect::Sqlite;
        assert_eq!(quote_ident("autoincrement", lite), "\"autoincrement\"");
        assert_eq!(
            quote_ident("autoincrement", Dialect::Postgres),
            "autoincrement"
        );
        assert_eq!(quote_ident("order", lite), "\"order\"");
        for w in [
            "select", "from", "where", "table", "group", "notnull", "join", "cast",
        ] {
            assert!(is_reserved(w, lite), "{w}");
        }
        // … but not those its grammar reads as names (`%fallback ID`).
        assert_eq!(quote_ident("key", lite), "key");
        assert_eq!(quote_ident("action", lite), "action");
        for w in [
            "key",
            "action",
            "first",
            "last",
            "query",
            "plan",
            "temp",
            "temporary",
            "view",
            "current",
            "match",
            "replace",
            "end",
            "row",
            "rows",
            "range",
            "offset",
            "asc",
            "desc",
            "do",
            "no",
            "glob",
            "pragma",
            "if",
            "with",
            "column",
            "materialized",
        ] {
            assert!(!is_reserved(w, lite), "{w}");
        }
        // MariaDB 10.6+ reserves `offset`: MySQL quotes it too.
        assert_eq!(quote_ident("offset", Dialect::Mysql), "`offset`");
        // The lexer's keywords that no dialect reserves need no quotes.
        assert_eq!(quote_ident("truncate", Dialect::Postgres), "truncate");
        assert_eq!(quote_ident("key", Dialect::Postgres), "key");
        assert_eq!(quote_ident("key", Dialect::Mysql), "`key`");
        for w in [
            "analyse",
            "lateral",
            "only",
            "both",
            "current_user",
            "limit",
        ] {
            assert!(is_reserved(w, Dialect::Postgres), "{w}");
        }
        for w in [
            "groups",
            "lock",
            "read",
            "condition",
            "usage",
            "use",
            "xor",
            "div",
            "mod",
            "index",
        ] {
            assert!(is_reserved(w, Dialect::Mysql), "{w}");
        }
        for d in ALL {
            assert!(is_reserved("Order", d), "{d:?}");
            assert!(!is_reserved("customers", d), "{d:?}");
        }
    }

    #[test]
    fn reserved_lists_are_sorted_uppercase() {
        for list in [PG_RESERVED, MYSQL_RESERVED, SQLITE_RESERVED] {
            assert!(list.windows(2).all(|w| w[0] < w[1]), "{:?}", list);
            assert!(list.iter().all(|w| *w == w.to_ascii_uppercase()));
            assert!(list.iter().all(|w| w.len() <= MAX_RESERVED_LEN));
        }
    }

    #[test]
    fn keyword_and_function_lists() {
        for d in ALL {
            let kw = keywords(d);
            for clause in [
                "FROM",
                "WHERE",
                "GROUP BY",
                "ORDER BY",
                "HAVING",
                "JOIN",
                "LEFT JOIN",
                "ON",
                "LIMIT",
                "CASE",
                "WHEN",
                "THEN",
                "ELSE",
                "END",
                "AND",
                "OR",
                "NOT",
                "NULL",
            ] {
                assert!(kw.contains(&clause), "{clause} ({d:?})");
            }
            // A MongoDB script only reads in SQL, one query at a time, with none
            // inside it: nothing takes a second `SELECT`.
            for clause in [
                "SELECT",
                "INSERT INTO",
                "VALUES",
                "UPDATE",
                "SET",
                "DELETE FROM",
                "WITH",
                "UNION",
            ] {
                let offered = d != Dialect::Mongodb;
                assert_eq!(kw.contains(&clause), offered, "{clause} ({d:?})");
            }
            let mut sorted = kw.to_vec();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(sorted.len(), kw.len(), "duplicate keyword ({d:?})");

            let f = functions(d);
            if d != Dialect::Mongodb {
                assert!(f.len() >= 40, "{} functions ({d:?})", f.len());
            }
            for name in [
                "count", "sum", "avg", "min", "max", "coalesce", "lower", "upper",
            ] {
                assert!(f.iter().any(|(n, _)| *n == name), "{name} ({d:?})");
            }
            let mut names: Vec<&str> = f.iter().map(|(n, _)| *n).collect();
            names.sort_unstable();
            names.dedup();
            assert_eq!(names.len(), f.len(), "duplicate function ({d:?})");
            assert!(f.iter().all(|(n, d)| !n.is_empty() && !d.is_empty()));
        }
        assert!(keywords(Dialect::Postgres).contains(&"ILIKE"));
        assert!(functions(Dialect::Postgres)
            .iter()
            .any(|(n, _)| *n == "jsonb_build_object"));
        assert!(functions(Dialect::Mysql)
            .iter()
            .any(|(n, _)| *n == "group_concat"));
        assert!(functions(Dialect::Sqlite)
            .iter()
            .any(|(n, _)| *n == "strftime"));
    }

    /// A `SELECT` with each function, by its name.
    fn call_of(name: &str) -> &'static str {
        match name {
            "count" => "count(*)",
            "sum" => "sum(a)",
            "avg" => "avg(a)",
            "min" => "min(a)",
            "max" => "max(a)",
            "coalesce" => "coalesce(a, 1)",
            "ifnull" => "ifnull(a, 1)",
            "nullif" => "nullif(a, 1)",
            "lower" => "lower(a)",
            "upper" => "upper(a)",
            "length" => "length(a)",
            "trim" => "trim(a)",
            "substring" => "substring(a, 1, 2)",
            "substr" => "substr(a, 1, 2)",
            "concat" => "concat(a, 'x')",
            "abs" => "abs(a)",
            "round" => "round(a, 2)",
            "ceil" => "ceil(a)",
            "floor" => "floor(a)",
            "year" => "year(a)",
            "month" => "month(a)",
            "day" => "day(a)",
            "hour" => "hour(a)",
            "extract" => "extract(YEAR FROM a)",
            "date" => "date(a)",
            "date_trunc" => "date_trunc('month', a)",
            "now" => "now()",
            "current_date" => "current_date()",
            "current_timestamp" => "current_timestamp()",
            "cast" => "cast(a AS INT)",
            "ObjectId" => "ObjectId('65a000000000000000000001')",
            "ISODate" => "ISODate('2024-01-02')",
            "uuid" => "uuid('00112233-4455-6677-8899-aabbccddeeff')",
            other => panic!("no example of {other}"),
        }
    }

    #[test]
    fn the_functions_of_mongodb_are_the_ones_it_translates() {
        let offered = functions(Dialect::Mongodb);
        for (name, _) in offered {
            let sql = format!("SELECT {} AS x FROM c", call_of(name));
            crate::mongo::sql::translate(&sql).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        }
        for f in crate::mongo::sql::words::FUNCTIONS {
            let found = offered.iter().find(|(n, _)| n.eq_ignore_ascii_case(f.name));
            assert_eq!(found.map(|(_, args)| *args), Some(f.args), "{}", f.name);
        }
        assert_eq!(offered.len(), crate::mongo::sql::words::FUNCTIONS.len());
    }

    /// A field, or a collection, called as any word the translator knows is read as that name
    /// when it is written as completion writes it.
    #[test]
    fn no_name_is_read_as_a_word_of_the_translator() {
        let of = |sql: &str| match crate::mongo::sql::translate(sql) {
            Ok(t) => t.js,
            Err(e) => panic!("{sql}: {e:?}"),
        };
        let mut quoted = Vec::new();
        for word in crate::mongo::sql::words::every() {
            for name in [word.to_ascii_lowercase(), word.to_string()] {
                let written = quote_ident(&name, Dialect::Mongodb);
                if written != name {
                    quoted.push(name.clone());
                }
                let (after, written) = match needs_quotes_after_dot(&name) {
                    true => (quote_with(&name, '"'), written),
                    false => (name.clone(), written),
                };
                for (sql, at) in [
                    ("SELECT # FROM c", &*written),
                    ("SELECT # AS x FROM c", &*written),
                    ("SELECT a, # FROM c", &*written),
                    ("SELECT DISTINCT # FROM c", &*written),
                    ("SELECT LOWER(#) AS x FROM c", &*written),
                    ("SELECT #, COUNT(*) FROM c GROUP BY #", &*written),
                    ("SELECT #.a FROM c", &*written),
                    ("SELECT a FROM c WHERE # = 1 AND 1 < #", &*written),
                    ("SELECT a FROM c WHERE # > '2024-01-02'", &*written),
                    ("SELECT a FROM c ORDER BY # DESC, a", &*written),
                    ("SELECT a FROM #", &*written),
                    ("SELECT #.a FROM # JOIN d ON #.b = d.b", &*written),
                    ("SELECT x.# FROM c x WHERE x.a.# = 1", &*after),
                ] {
                    let as_name = sql.replace('#', &format!("\"{name}\""));
                    let sql = sql.replace('#', at);
                    assert_eq!(of(&sql), of(&as_name), "{sql}");
                }
            }
        }
        // And no other has quotes.
        let bare = ["CURRENT_DATE", "CURRENT_TIMESTAMP"];
        for name in quoted {
            let upper = name.to_ascii_uppercase();
            let is_word = is_reserved(&name, Dialect::Mongodb) || bare.contains(&&*upper);
            assert!(is_word, "{name}");
        }
    }

    /// Statements that use every word completion offers; every reserved word is offered, but
    /// for the ones of what is refused.
    #[test]
    fn the_words_of_mongodb_are_the_ones_it_translates() {
        let statements = [
            "SELECT DISTINCT a AS b FROM c WHERE a IS NULL ORDER BY b ASC NULLS FIRST",
            "SELECT a, COUNT(*) FROM c GROUP BY a HAVING COUNT(*) > 1 ORDER BY a DESC NULLS LAST",
            "SELECT p.a FROM p JOIN q ON p.a = q.b LEFT JOIN r ON r.a = p.a LIMIT 1 OFFSET 2",
            "SELECT p.a FROM p INNER JOIN q ON p.a = q.b LEFT OUTER JOIN r ON r.a = p.a",
            "SELECT CASE WHEN a = TRUE THEN 1 ELSE 2 END AS x FROM c",
            "SELECT a FROM c WHERE a IS NOT NULL AND NOT (a = FALSE) OR a IN (1, 2)",
            "SELECT a FROM c WHERE a BETWEEN 1 AND 2 AND b LIKE 'x%' AND b ILIKE 'y%'",
            "SELECT a FROM c WHERE a > NOW() - INTERVAL '7 days'",
        ];
        for sql in statements {
            crate::mongo::sql::translate(sql).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        }
        let uses = |word: &str| {
            let sql = format!(" {} ", statements.join(" ").replace(['(', ')', ','], " "));
            sql.contains(&format!(" {word} "))
        };
        let offered = keywords(Dialect::Mongodb);
        for word in offered {
            assert!(uses(word), "{word} is offered and no statement has it");
        }
        let refused = [
            "ALL",
            "CROSS",
            "EXCEPT",
            "FETCH",
            "FOR",
            "FULL",
            "INTERSECT",
            "NATURAL",
            "RIGHT",
            // Of a query inside another one: the first is there already.
            "SELECT",
            "UNION",
            "USING",
            "WITH",
        ];
        for word in crate::mongo::sql::words::RESERVED {
            let is_offered = offered.iter().any(|w| w.split(' ').any(|w| w == *word));
            assert_eq!(is_offered, !refused.contains(word), "{word}");
            assert!(is_reserved(word, Dialect::Mongodb), "{word}");
        }
        for word in ["by", "into", "values", "delete", "key", "date", "exists"] {
            assert!(!needs_quotes(word, Dialect::Mongodb), "{word}");
            let sql = format!("SELECT {word} FROM c WHERE {word} = 1");
            crate::mongo::sql::translate(&sql).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        }
    }
}
