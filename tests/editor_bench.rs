//! The editor's per-key budget on a large file: in a 10 000-line (~1 MB)
//! SQL file, bringing the token cache up to date after a key and finding
//! the statement under the cursor take at most 1 ms at the median and 5 ms
//! at the 99th percentile, in release. In a script of the MongoDB shell as
//! long, bringing the cache up to date does (the statement under the cursor
//! is not looked for on every key there).
//!
//! Ignored by default; run it with
//! `cargo test --release --test editor_bench -- --ignored --nocapture`.

use std::hint::black_box;
use std::time::{Duration, Instant};

use databasetui::editor::tokens::TokenCache;
use databasetui::editor::{Buffer, Pos};
use databasetui::lang::Language;
use databasetui::sql::{statement_at, tokenize, Dialect};

const LINES: usize = 10_000;
const KEYS: usize = 1_000;
const MEDIAN_BUDGET: Duration = Duration::from_millis(1);
const P99_BUDGET: Duration = Duration::from_millis(5);
/// For the key that makes a MongoDB script be lexed again whole: loose, so
/// that only a change in how that cost grows fails.
const WHOLE_BUDGET: Duration = Duration::from_millis(250);

/// Statements of every shape the lexer knows, a few lines each, padded so
/// that 10 000 lines make about 1 MB.
const STATEMENTS: &[&str] = &[
    "SELECT o.id, o.customer_id, o.total_amount, o.discount_amount, o.created_at, o.updated_at,\n       \
     c.name AS customer_name, c.email AS customer_email, c.country AS customer_country\n  \
     FROM orders o JOIN customers c ON c.id = o.customer_id -- the customer of each order, if any\n \
     WHERE o.status = 'shipped' AND o.created_at >= DATE '2024-01-01' AND o.total_amount > 100.50\n \
     ORDER BY o.created_at DESC, o.id LIMIT 500 OFFSET 1000; -- a page of the shipped orders list",
    "/* Monthly revenue per country, with the running total over the year and the share of\n   \
     each month in it (window functions over an aggregate; a nested comment /* ok */ too). */\n\
     SELECT country, date_trunc('month', paid_at) AS month, sum(amount) AS revenue, count(*) AS n,\n       \
     sum(sum(amount)) OVER (PARTITION BY country ORDER BY date_trunc('month', paid_at)) AS running\n  \
     FROM payments WHERE paid_at >= now() - interval '1 year' AND amount > 0 GROUP BY 1, 2;",
    "INSERT INTO audit_log (event, payload, created_at, created_by, source_ip, user_agent) VALUES\n  \
     ('login', '{\"user\": 42, \"ip\": \"10.0.0.1\", \"agent\": \"Mozilla/5.0 (X11; Linux x86_64)\"}', now(), 42, '10.0.0.1', 'cli'),\n  \
     ('logout', 'it''s a quoted string with a ; semicolon and -- no comment in it at all', now(), 42, '10.0.0.1', 'cli');",
    "CREATE OR REPLACE FUNCTION touch_updated_at() RETURNS trigger LANGUAGE plpgsql AS $body$\n\
     BEGIN -- the body is one dollar-quoted string, with its own semicolons and comments\n  \
     NEW.updated_at := now(); NEW.revision := coalesce(OLD.revision, 0) + 1; -- bump the revision\n  \
     RETURN NEW; -- the row as it will be written, with both columns set by the trigger above\n\
     END;\n$body$; -- end of the function",
    "UPDATE products SET price = price * 1.07, description = E'line one\\nline two \\'quoted\\' here'\n \
     WHERE category_id IN (SELECT id FROM categories WHERE name LIKE 'tools%' OR name LIKE 'garden%')\n   \
     AND price::numeric < 999.99 AND discontinued IS NOT TRUE AND stock_quantity > 0 -- in stock only\n\
     RETURNING id, price, description, category_id, updated_at, stock_quantity, discontinued;",
    "-- A comment-only paragraph between statements, the kind people leave in long scripts to\n\
     -- explain what follows. It holds no code at all, so it never makes a statement on its own.\n\n\
     DELETE FROM sessions WHERE expires_at < now() - interval '30 days' AND user_id = $1 AND kind = 'web';",
];

/// What every line of [`big_file`] starts with.
const INDENT: &str = "                    ";

/// Statements of JavaScript, as in a script of the MongoDB shell.
const JAVASCRIPT: &[&str] = &[
    "db.orders.find({ status: \"shipped\", total_amount: { $gt: 100.5 }, created_at: { $gte: ISODate(\"2024-01-01\") } })\n  \
     .sort({ created_at: -1, _id: 1 }) // the most recent ones first, and a stable order\n  \
     .limit(500)",
    "const revenue = db.payments.aggregate([\n  \
     { $match: { paid_at: { $gte: new Date(Date.now() - 365 * 24 * 3600 * 1000) }, amount: { $gt: 0 } } },\n  \
     { $group: { _id: { country: \"$country\", month: { $month: \"$paid_at\" } }, revenue: { $sum: \"$amount\" } } },\n  \
     { $sort: { \"_id.country\": 1, \"_id.month\": 1 } }, /* one row per country and month */\n\
     ]).toArray();",
    "for (const row of revenue) {\n  \
     if (row.revenue / 100 > 1000) print(`${row._id.country}: ${(row.revenue / 100).toFixed(2)} in the month`);\n  \
     else print('nothing; or \\'almost\\' nothing'.replace(/no(thing)?/g, \"\"), row._id.month);\n\
     }",
];

/// `SELECT`s, as in a script of the MongoDB shell, each with what ends it.
const SELECTS: &[&str] = &[
    "SELECT o._id, o.customer_id, o.total_amount, o.`discount amount`, o.created_at, o.updated_at,\n       \
     c.name AS customer_name, c.email AS customer_email, c.address.country AS \"country\"\n  \
     FROM orders o JOIN customers c ON c._id = o.customer_id -- the customer of each order; if any\n \
     WHERE o.status = 'shipped' AND o.created_at >= DATE '2024-01-01' AND o.total_amount > 100.50\n \
     ORDER BY o.created_at DESC, o._id LIMIT 500 OFFSET 1000; -- a page of the shipped orders list",
    "SELECT country, DATE_TRUNC('month', paid_at) AS month, SUM(amount) AS revenue, COUNT(*) AS n\n  \
     /* a comment; with a separator in it */ FROM payments WHERE amount > 0 AND kind <> 'it''s a test'\n \
     GROUP BY country, DATE_TRUNC('month', paid_at) HAVING SUM(amount) > 1000\n",
];

/// A text of `LINES` lines made of [`STATEMENTS`].
fn big_file() -> String {
    big_file_of(STATEMENTS)
}

/// A text of `LINES` lines made of `statements`, separated by line
/// breaks and, every few statements, a blank line.
fn big_file_of(statements: &[&str]) -> String {
    let mut out = String::new();
    let mut lines = 0;
    let mut i = 0;
    while lines < LINES {
        // Indented, as in a script of nested blocks.
        for line in statements[i % statements.len()].lines() {
            out.push_str(INDENT);
            out.push_str(line);
            out.push('\n');
            lines += 1;
        }
        if i % 3 == 2 && lines < LINES {
            out.push('\n');
            lines += 1;
        }
        i += 1;
    }
    out
}

/// A small xorshift generator: the same seed, the same keys.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        (x % n as u64) as usize
    }
}

#[test]
#[ignore = "release-mode timing; run with --ignored --nocapture"]
fn keystroke_in_ten_thousand_lines_under_budget() {
    let text = big_file();
    let dialect = Dialect::Postgres;
    let mut buf = Buffer::from_text(&text);
    let mut cache = TokenCache::new();
    let start = Instant::now();
    cache.sync(&buf, Language::Sql(dialect));
    let first = start.elapsed();
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    let mut times = Vec::with_capacity(KEYS);
    for _ in 0..KEYS {
        let line = rng.below(buf.line_count());
        let col = rng.below(buf.line_len(line) + 1);
        buf.set_cursor(Pos { line, col });
        match rng.below(20) {
            0 => buf.newline(),
            1 => buf.backspace(),
            2 => buf.insert_str(" "),
            _ => buf.insert_str(&char::from(b'a' + rng.below(26) as u8).to_string()),
        }
        let offset = buf.byte_offset(buf.cursor());
        let t = Instant::now();
        cache.sync(&buf, Language::Sql(dialect));
        let found = cache.statement_at(&buf, offset);
        times.push(t.elapsed());
        black_box(found);
    }
    // The worst key: a dollar quote opened at the top turns the whole file
    // into a string, and undoing it turns it back (both lex every line).
    let mut worst = Duration::ZERO;
    buf.set_cursor(Pos { line: 0, col: 0 });
    for open in [true, false] {
        if open {
            buf.insert_str("$q$");
        } else {
            buf.undo();
        }
        let t = Instant::now();
        cache.sync(&buf, Language::Sql(dialect));
        black_box(cache.statement_at(&buf, 0));
        worst = worst.max(t.elapsed());
    }
    times.sort();
    let median = times[KEYS / 2];
    let p99 = times[KEYS * 99 / 100];
    println!(
        "{} lines, {} bytes: first sync {first:?}; per key (sync + statement_at): \
         median {median:?}, p99 {p99:?}, max {:?}; dollar quote at the top {worst:?}",
        buf.line_count(),
        buf.len_bytes(),
        times[KEYS - 1]
    );
    // The cache still agrees with lexing the whole text.
    let whole = buf.text();
    let n = buf.line_count();
    assert_eq!(cache.tokens_in_lines(&buf, 0..n), tokenize(&whole, dialect));
    let offset = buf.byte_offset(buf.cursor());
    assert_eq!(
        cache.statement_at(&buf, offset),
        statement_at(&whole, offset, dialect)
    );
    assert!(median <= MEDIAN_BUDGET, "median {median:?}");
    assert!(p99 <= P99_BUDGET, "p99 {p99:?}");
}

/// The same keys in 10 000 lines of a MongoDB script: JavaScript, `SELECT`s
/// and both. The worst key there is a `(` opened on the first line: it takes
/// every statement below into the bracket, so every line is lexed again.
#[test]
#[ignore = "release-mode timing; run with --ignored --nocapture"]
fn keystroke_in_ten_thousand_lines_of_a_mongo_script_under_budget() {
    let lang = Language::MongoShell;
    let mixed = [JAVASCRIPT, SELECTS].concat();
    let mut over = Vec::new();
    for (name, statements) in [
        ("JavaScript", JAVASCRIPT),
        ("SELECTs", SELECTS),
        ("both", &mixed),
    ] {
        let mut buf = Buffer::from_text(&big_file_of(statements));
        let mut cache = TokenCache::new();
        let start = Instant::now();
        cache.sync(&buf, lang);
        let first = start.elapsed();
        let mut rng = Rng(0x2545_f491_4f6c_dd1d);
        let mut times = Vec::with_capacity(KEYS);
        for _ in 0..KEYS {
            let line = rng.below(buf.line_count());
            let col = rng.below(buf.line_len(line) + 1);
            buf.set_cursor(Pos { line, col });
            buf.insert_str(&char::from(b'a' + rng.below(26) as u8).to_string());
            let t = Instant::now();
            cache.sync(&buf, lang);
            times.push(t.elapsed());
        }
        let mut worst = Duration::ZERO;
        buf.set_cursor(Pos { line: 0, col: 0 });
        for open in [true, false] {
            if open {
                buf.insert_str("(");
            } else {
                buf.undo();
            }
            let t = Instant::now();
            cache.sync(&buf, lang);
            worst = worst.max(t.elapsed());
        }
        times.sort();
        let median = times[KEYS / 2];
        let p99 = times[KEYS * 99 / 100];
        let whole = buf.text();
        let t = Instant::now();
        black_box(cache.statement_at(&buf, whole.len() / 2));
        let statement = t.elapsed();
        println!(
            "{name}: {} lines, {} bytes: first sync {first:?}; per key (sync): median {median:?}, \
             p99 {p99:?}, max {:?}; a `(` at the top {worst:?}; statement_at {statement:?}",
            buf.line_count(),
            buf.len_bytes(),
            times[KEYS - 1]
        );
        // The cache still agrees with lexing the whole text.
        let n = buf.line_count();
        assert_eq!(
            cache.tokens_in_lines(&buf, 0..n),
            databasetui::mongo::tokenize(&whole)
        );
        if median > MEDIAN_BUDGET || p99 > P99_BUDGET || worst > WHOLE_BUDGET {
            over.push(format!(
                "{name}: median {median:?}, p99 {p99:?}, a `(` at the top {worst:?}"
            ));
        }
    }
    assert!(over.is_empty(), "over budget: {over:?}");
}
