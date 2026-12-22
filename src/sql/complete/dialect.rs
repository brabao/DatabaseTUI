//! Dialect-specific rules: when an identifier needs quotes and how to
//! quote it, the reserved words, and the keywords and built-in functions
//! offered by completion.

use std::borrow::Cow;

use crate::sql::Dialect;

mod words;

use self::words::{
    CLICKHOUSE_FUNCTIONS, CLICKHOUSE_KEYWORDS, CLICKHOUSE_RESERVED, GENERIC_FUNCTIONS,
    GENERIC_KEYWORDS, MYSQL_FUNCTIONS, MYSQL_KEYWORDS, MYSQL_RESERVED, PG_FUNCTIONS, PG_KEYWORDS,
    PG_RESERVED, SQLITE_FUNCTIONS, SQLITE_KEYWORDS, SQLITE_RESERVED,
};

/// Longer than any reserved word.
const MAX_RESERVED_LEN: usize = 32;

/// Whether `word` is reserved in dialect `d`, without case: PostgreSQL's
/// reserved key words, MySQL's (and MariaDB's) reserved words, SQLite's
/// keywords, the few ClickHouse takes as keywords where a name can stand;
/// for [`Dialect::Generic`], those of PostgreSQL or MySQL. A reserved word
/// needs quotes to be read as a name.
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
        Dialect::Clickhouse => found(CLICKHOUSE_RESERVED),
        Dialect::Generic => found(PG_RESERVED) || found(MYSQL_RESERVED),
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
        Dialect::Clickhouse => CLICKHOUSE_KEYWORDS,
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
        Dialect::Clickhouse => CLICKHOUSE_FUNCTIONS,
    }
}

/// Whether `name` needs quotes in dialect `d` to be read back as itself:
/// when it is empty, starts with a digit, is reserved in `d` (see
/// [`is_reserved`]) or has a character outside `[a-z0-9_]`. Uppercase letters need quotes in
/// [`Dialect::Postgres`] and [`Dialect::Generic`] (which fold unquoted
/// names), not in [`Dialect::Mysql`], [`Dialect::Sqlite`] nor
/// [`Dialect::Clickhouse`].
pub fn needs_quotes(name: &str, d: Dialect) -> bool {
    let upper_ok = matches!(d, Dialect::Mysql | Dialect::Sqlite | Dialect::Clickhouse);
    let plain = |b: u8| {
        b.is_ascii_lowercase()
            || b.is_ascii_digit()
            || b == b'_'
            || (upper_ok && b.is_ascii_uppercase())
    };
    match name.as_bytes().first() {
        None => true,
        Some(b) if b.is_ascii_digit() => true,
        _ => !name.bytes().all(plain) || is_reserved(name, d),
    }
}

/// `name` as written in dialect `d`: unchanged when it needs no quotes (see
/// [`needs_quotes`]), else between `"` ([`Dialect::Postgres`],
/// [`Dialect::Sqlite`], [`Dialect::Generic`]) or `` ` `` ([`Dialect::Mysql`],
/// [`Dialect::Clickhouse`]), with that quote doubled inside.
pub fn quote_ident(name: &str, d: Dialect) -> Cow<'_, str> {
    if !needs_quotes(name, d) {
        return Cow::Borrowed(name);
    }
    let quote = match d {
        Dialect::Mysql | Dialect::Clickhouse => '`',
        Dialect::Postgres | Dialect::Sqlite | Dialect::Generic => '"',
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

        let ck = Dialect::Clickhouse;
        assert_eq!(quote_ident("distinct", ck), "`distinct`");
        // A name ClickHouse reads as one: no quotes, whatever the case.
        assert_eq!(quote_ident("order", ck), "order");
        assert_eq!(quote_ident("Pedido", ck), "Pedido");
        assert_eq!(quote_ident("a`b", ck), "`a``b`");
        assert_eq!(quote_ident("a\"b", ck), "`a\"b`");
        assert_eq!(quote_ident("my table", ck), "`my table`");
    }

    #[test]
    fn needs_quotes_rules() {
        for d in ALL {
            assert!(needs_quotes("", d));
            assert!(needs_quotes("9lives", d));
            assert!(needs_quotes("a-b", d));
            assert!(needs_quotes("ação", d));
            assert!(!needs_quotes("_tmp9", d));
        }
        assert!(needs_quotes("Pedido", Dialect::Postgres));
        assert!(needs_quotes("Pedido", Dialect::Generic));
        assert!(!needs_quotes("Pedido", Dialect::Mysql));
        assert!(!needs_quotes("Pedido", Dialect::Sqlite));
        assert!(!needs_quotes("Pedido", Dialect::Clickhouse));
        for d in [
            Dialect::Generic,
            Dialect::Postgres,
            Dialect::Mysql,
            Dialect::Sqlite,
        ] {
            assert!(needs_quotes("select", d), "{d:?}");
        }
        // Measured: ClickHouse reads `select` as a column (`SELECT select
        // FROM t` runs).
        assert!(!needs_quotes("select", Dialect::Clickhouse));
    }

    const ALL: [Dialect; 5] = [
        Dialect::Generic,
        Dialect::Postgres,
        Dialect::Mysql,
        Dialect::Sqlite,
        Dialect::Clickhouse,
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
        // ClickHouse takes a word as a keyword only where a clause needs
        // one: `order` and `from` are columns there, `distinct` is not.
        let ck = Dialect::Clickhouse;
        assert!(!is_reserved("Order", ck));
        assert!(!is_reserved("from", ck));
        assert!(!is_reserved("key", ck));
        assert!(is_reserved("distinct", ck));
        assert!(is_reserved("Not", ck));
        assert!(is_reserved("sample", ck), "after a table, a bare alias");
        for d in ALL {
            assert!(!is_reserved("customers", d), "{d:?}");
        }
        for d in [
            Dialect::Generic,
            Dialect::Postgres,
            Dialect::Mysql,
            Dialect::Sqlite,
        ] {
            assert!(is_reserved("Order", d), "{d:?}");
        }
    }

    #[test]
    fn reserved_lists_are_sorted_uppercase() {
        for list in [
            PG_RESERVED,
            MYSQL_RESERVED,
            SQLITE_RESERVED,
            CLICKHOUSE_RESERVED,
        ] {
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
                "SELECT",
                "FROM",
                "WHERE",
                "GROUP BY",
                "ORDER BY",
                "HAVING",
                "JOIN",
                "LEFT JOIN",
                "ON",
                "INSERT INTO",
                "VALUES",
                "UPDATE",
                "SET",
                "DELETE FROM",
                "WITH",
                "UNION",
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
            let mut sorted = kw.to_vec();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(sorted.len(), kw.len(), "duplicate keyword ({d:?})");

            let f = functions(d);
            assert!(f.len() >= 40, "{} functions ({d:?})", f.len());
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
        assert!(keywords(Dialect::Clickhouse).contains(&"PREWHERE"));
        assert!(functions(Dialect::Clickhouse)
            .iter()
            .any(|(n, _)| *n == "uniqExact"));
    }
}
