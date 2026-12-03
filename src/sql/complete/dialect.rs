//! Dialect-specific spelling of names: when an identifier needs quotes and
//! how to quote it.

use std::borrow::Cow;

use crate::sql::{is_keyword, Dialect};

/// Whether `name` needs quotes in dialect `d` to be read back as itself:
/// when it is empty, starts with a digit, is a reserved word of the lexer or
/// has a character outside `[a-z0-9_]`. Uppercase letters need quotes in
/// [`Dialect::Postgres`] and [`Dialect::Generic`] (which fold unquoted
/// names), not in [`Dialect::Mysql`] nor [`Dialect::Sqlite`].
pub fn needs_quotes(name: &str, d: Dialect) -> bool {
    let upper_ok = matches!(d, Dialect::Mysql | Dialect::Sqlite);
    let plain = |b: u8| {
        b.is_ascii_lowercase()
            || b.is_ascii_digit()
            || b == b'_'
            || (upper_ok && b.is_ascii_uppercase())
    };
    match name.as_bytes().first() {
        None => true,
        Some(b) if b.is_ascii_digit() => true,
        _ => !name.bytes().all(plain) || is_keyword(name),
    }
}

/// `name` as written in dialect `d`: unchanged when it needs no quotes (see
/// [`needs_quotes`]), else between `"` ([`Dialect::Postgres`],
/// [`Dialect::Sqlite`], [`Dialect::Generic`]) or `` ` `` ([`Dialect::Mysql`]),
/// with that quote doubled inside.
pub fn quote_ident(name: &str, d: Dialect) -> Cow<'_, str> {
    if !needs_quotes(name, d) {
        return Cow::Borrowed(name);
    }
    let quote = match d {
        Dialect::Mysql => '`',
        Dialect::Postgres | Dialect::Sqlite | Dialect::Generic => '"',
    };
    let mut s = String::with_capacity(name.len() + 2);
    s.push(quote);
    for c in name.chars() {
        if c == quote {
            s.push(quote);
        }
        s.push(c);
    }
    s.push(quote);
    Cow::Owned(s)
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
    }

    #[test]
    fn needs_quotes_rules() {
        for d in [
            Dialect::Generic,
            Dialect::Postgres,
            Dialect::Mysql,
            Dialect::Sqlite,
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
    }
}
