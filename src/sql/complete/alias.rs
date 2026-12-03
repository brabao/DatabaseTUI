//! Aliases generated for the tables of suggested JOIN clauses.
//!
//! An alias is made of the initials of the table name's words, in
//! lowercase ASCII, so it never needs quotes: `order_items` → `oi`,
//! `customerAddress` → `ca`.

use crate::sql::{is_keyword, Dialect};

use super::dialect::is_reserved;

/// The alias of a name without any word that starts with an ASCII letter
/// (`2020`, `ação`): `t`, for "table".
const FALLBACK: &str = "t";

/// An alias for `table`: the initials of its words, lowercased.
///
/// Words are separated by `_`, spaces (any character other than a letter or
/// digit) and camelCase transitions (`HTTPRequest` is `HTTP` and
/// `Request`); words that do not start with an ASCII letter give no initial.
/// While the alias collides, without case, with a name in `taken`, with a
/// reserved word of dialect `d` or with a keyword of the lexer, the next
/// letters of the last word are appended one by one (`customers` with `c`
/// taken → `cu`, then `cus`, …); once they run out, a number from 2 follows
/// the initials (`t` → `t2`).
pub fn generate(table: &str, taken: &[&str], d: Dialect) -> String {
    let words = words(table);
    let base = initials(&words);
    let mut alias = base.clone();
    if is_free(&alias, taken, d) {
        return alias;
    }
    // Every word starts with an ASCII letter (see `words`): byte 1 is the
    // second character.
    let rest = words.last().map_or("", |w| &w[1..]);
    for c in rest.chars().filter(char::is_ascii_alphabetic) {
        alias.push(c.to_ascii_lowercase());
        if is_free(&alias, taken, d) {
            return alias;
        }
    }
    numbered(&base, taken, d)
}

/// An alias for one more reference to `table`, which the statement already
/// names (a self-join): the initials, else the initials with a number from
/// 2 (`employees` with `e` taken → `e2`), as two references to one table
/// read best.
///
/// The initials are those of [`generate`] with nothing taken, so they are
/// never a reserved word of `d`.
pub fn generate_numbered(table: &str, taken: &[&str], d: Dialect) -> String {
    let base = generate(table, &[], d);
    if is_free(&base, taken, d) {
        return base;
    }
    numbered(&base, taken, d)
}

/// `base` followed by the first number from 2 that makes it free.
fn numbered(base: &str, taken: &[&str], d: Dialect) -> String {
    let mut n: u64 = 2;
    loop {
        let alias = format!("{base}{n}");
        // Terminates: `taken` is finite and each number is a new alias.
        if is_free(&alias, taken, d) {
            return alias;
        }
        n += 1;
    }
}

/// Whether `alias` is not reserved in `d`, not a keyword of the lexer
/// (which the completion analyzer would read as a clause word, like `set`
/// or `by`) and not, without case, in `taken`.
fn is_free(alias: &str, taken: &[&str], d: Dialect) -> bool {
    !is_reserved(alias, d)
        && !is_keyword(alias)
        && !taken.iter().any(|t| t.eq_ignore_ascii_case(alias))
}

/// The initials of `words`, lowercased, or [`FALLBACK`] when there are none.
fn initials(words: &[&str]) -> String {
    let s: String = words
        .iter()
        .filter_map(|w| w.chars().next())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if s.is_empty() {
        FALLBACK.to_string()
    } else {
        s
    }
}

/// The words of `name` that start with an ASCII letter, split at characters
/// other than letters and digits and at camelCase transitions.
fn words(name: &str) -> Vec<&str> {
    let chars: Vec<(usize, char)> = name.char_indices().collect();
    let mut words = Vec::new();
    let mut start: Option<usize> = None;
    for (i, &(at, c)) in chars.iter().enumerate() {
        if !c.is_alphanumeric() {
            if let Some(s) = start.take() {
                words.push(&name[s..at]);
            }
            continue;
        }
        let prev = i.checked_sub(1).map(|p| chars[p].1);
        let next = chars.get(i + 1).map(|&(_, n)| n);
        let camel = c.is_uppercase()
            && match prev {
                Some(p) if p.is_lowercase() || p.is_numeric() => true,
                Some(p) if p.is_uppercase() => next.is_some_and(char::is_lowercase),
                _ => false,
            };
        match start {
            Some(s) if camel => {
                words.push(&name[s..at]);
                start = Some(at);
            }
            Some(_) => {}
            None => start = Some(at),
        }
    }
    if let Some(s) = start {
        words.push(&name[s..]);
    }
    words.retain(|w| w.starts_with(|c: char| c.is_ascii_alphabetic()));
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    const PG: Dialect = Dialect::Postgres;

    #[test]
    fn initials_and_collisions() {
        assert_eq!(generate("order_items", &[], PG), "oi");
        assert_eq!(generate("customerAddress", &[], PG), "ca");
        assert_eq!(generate("Customer", &[], PG), "c");
        assert_eq!(generate("customers", &["c"], PG), "cu");
        // Taken aliases are compared without case.
        assert_eq!(generate("customers", &["C", "CU"], PG), "cus");
        assert_eq!(generate("t", &["t"], PG), "t2");
        assert_eq!(generate("t", &["t", "T2"], PG), "t3");
        let a = generate("on_hold", &["oh"], PG);
        assert_ne!(a, "oh");
        assert_ne!(a, "on");
        assert_eq!(a, "oho");
        // Reserved words are never generated: `is`, `as`, `on`.
        assert_eq!(generate("in_stock", &[], PG), "ist");
        assert_eq!(generate("app_settings", &[], PG), "ase");
        assert_eq!(generate("on", &[], PG), "o");
    }

    #[test]
    fn word_boundaries() {
        assert_eq!(generate("order items", &[], PG), "oi");
        assert_eq!(generate("HTTPRequest_log", &[], PG), "hrl");
        assert_eq!(generate("ORDERS", &[], PG), "o");
        // Words that do not start with an ASCII letter give no initial.
        assert_eq!(generate("sales_2020", &[], PG), "s");
        assert_eq!(generate("2020", &[], PG), "t");
        assert_eq!(generate("", &[], PG), "t");
    }

    #[test]
    fn numbered_for_repeated_tables() {
        assert_eq!(
            generate_numbered("employees", &["e", "employees"], PG),
            "e2"
        );
        assert_eq!(generate_numbered("employees", &["e", "e2"], PG), "e3");
        assert_eq!(generate_numbered("employees", &["emp"], PG), "e");
        assert_eq!(generate_numbered("in_stock", &["ist"], PG), "ist2");
    }

    #[test]
    fn never_a_reserved_word_of_the_dialect() {
        let my = Dialect::Mysql;
        // `use` is reserved in MySQL, `user` in PostgreSQL.
        assert_eq!(generate("users", &["u", "us"], my), "user");
        assert_eq!(generate("users", &["u", "us"], PG), "use");
        assert_eq!(generate("users", &["u", "us", "use"], PG), "users");
        // `div` is a MySQL operator.
        assert_eq!(generate("data_import_versions", &[], my), "dive");
        assert_eq!(generate("data_import_versions", &[], PG), "div");
        assert_eq!(
            generate_numbered("data_import_versions", &["dive"], my),
            "dive2"
        );
        // Every dialect: no generated alias is reserved.
        for d in [Dialect::Generic, PG, my, Dialect::Sqlite] {
            for table in [
                "users",
                "order_items",
                "read_events",
                "rank",
                "on_hold",
                "lock",
                "key_map",
            ] {
                for taken in [
                    &[][..],
                    &["u", "us", "oi", "re", "r", "o", "l", "k", "km"][..],
                ] {
                    let a = generate(table, taken, d);
                    assert!(!is_reserved(&a, d), "{a} ({table}, {d:?})");
                    let a = generate_numbered(table, taken, d);
                    assert!(!is_reserved(&a, d), "{a} ({table}, {d:?})");
                }
            }
        }
    }
}
