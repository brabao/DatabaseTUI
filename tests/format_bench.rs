//! The formatter's budget on a large file: formatting a 10 000-line SQL
//! script takes less than 100 ms, in release (the formatter runs on the UI
//! thread).
//!
//! Ignored by default; run it with
//! `cargo test --release --test format_bench -- --ignored --nocapture`.

use std::hint::black_box;
use std::time::{Duration, Instant};

use databasetui::format::{format, FormatOptions};
use databasetui::sql::{split_statements, Dialect};

const LINES: usize = 10_000;
const RUNS: usize = 7;
const BUDGET: Duration = Duration::from_millis(100);

/// Statements of the shapes the layout handles (lists, conditions, joins,
/// subqueries, `CASE`, CTEs, DML, DDL, comments), a few lines each, plus one
/// it leaves as it is.
const STATEMENTS: &[&str] = &[
    "SELECT o.id, o.customer_id, o.total_amount, o.discount_amount, o.created_at, o.updated_at,\n       \
     c.name AS customer_name, c.email AS customer_email, c.country AS customer_country\n  \
     FROM orders o JOIN customers c ON c.id = o.customer_id -- the customer of each order\n \
     WHERE o.status = 'shipped' AND o.created_at >= DATE '2024-01-01' AND o.total_amount > 100.50\n \
     ORDER BY o.created_at DESC, o.id LIMIT 500 OFFSET 1000;",
    "/* Monthly revenue per country, with the running total over the year. */\n\
     SELECT country, date_trunc('month', paid_at) AS month, sum(amount) AS revenue, count(*) AS n,\n       \
     sum(sum(amount)) OVER (PARTITION BY country ORDER BY date_trunc('month', paid_at)) AS running\n  \
     FROM payments WHERE paid_at >= now() - interval '1 year' AND amount > 0 GROUP BY 1, 2;",
    "INSERT INTO audit_log (event, payload, created_at, created_by, source_ip, user_agent) VALUES\n  \
     ('login', '{\"user\": 42, \"ip\": \"10.0.0.1\"}', now(), 42, '10.0.0.1', 'cli'),\n  \
     ('logout', 'it''s a quoted string with a ; semicolon', now(), 42, '10.0.0.1', 'cli');",
    "WITH big AS (SELECT customer_id, sum(total) AS s FROM orders GROUP BY customer_id\n  \
     HAVING sum(total) > 1000) SELECT c.name, big.s, CASE WHEN big.s > 10000 THEN 'gold'\n  \
     WHEN big.s > 5000 THEN 'silver' ELSE 'bronze' END AS tier FROM customers c\n  \
     JOIN big ON big.customer_id = c.id WHERE c.country IN ('BR', 'PT', 'AO', 'MZ');",
    "UPDATE products SET price = price * 1.07, description = 'line one'\n \
     WHERE category_id IN (SELECT id FROM categories WHERE name LIKE 'tools%' OR name LIKE 'garden%')\n   \
     AND price::numeric < 999.99 AND discontinued IS NOT TRUE AND stock_quantity > 0 -- in stock\n\
     RETURNING id, price, description, category_id, updated_at, stock_quantity, discontinued;",
    "CREATE TABLE IF NOT EXISTS order_items (id bigserial PRIMARY KEY, order_id bigint NOT NULL\n  \
     REFERENCES orders (id) ON DELETE CASCADE, sku text NOT NULL, quantity integer NOT NULL\n  \
     CHECK (quantity > 0), price numeric(12, 2) NOT NULL DEFAULT 0);",
    "-- Old sessions go.\n\
     DELETE FROM sessions WHERE expires_at < now() - interval '30 days' AND user_id = $1 AND kind = 'web';",
    "ALTER TABLE orders ADD COLUMN note text;",
];

/// A text of `LINES` lines made of [`STATEMENTS`], with a blank line every
/// few statements.
fn big_file() -> String {
    let mut out = String::new();
    let mut lines = 0;
    let mut i = 0;
    while lines < LINES {
        for line in STATEMENTS[i % STATEMENTS.len()].lines() {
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

#[test]
#[ignore = "release-only timing; run with --release -- --ignored"]
fn ten_thousand_lines_under_budget() {
    let src = big_file();
    let dialect = Dialect::Postgres;
    let statements = split_statements(&src, dialect).len();
    for (name, opts) in [
        ("width 120", FormatOptions::default()),
        (
            "width 40",
            FormatOptions {
                max_line_length: Some(40),
                ..FormatOptions::default()
            },
        ),
        (
            "no limit",
            FormatOptions {
                max_line_length: None,
                ..FormatOptions::default()
            },
        ),
    ] {
        let mut times = Vec::with_capacity(RUNS);
        let mut out = None;
        for _ in 0..RUNS {
            let start = Instant::now();
            let o = black_box(format(black_box(&src), dialect, &opts));
            times.push(start.elapsed());
            out = Some(o);
        }
        times.sort();
        let median = times[RUNS / 2];
        let out = out.expect("ran at least once");
        println!(
            "format {name}: {} lines, {} KB, {statements} statements ({} formatted, {} skipped) \
             → {} lines; best {:?}, median {:?}, worst {:?}",
            src.lines().count(),
            src.len() / 1024,
            out.formatted,
            out.skipped,
            out.text.lines().count(),
            times[0],
            median,
            times[RUNS - 1],
        );
        // Every statement but the unsupported `ALTER`s is laid out: the
        // guard refused none.
        assert_eq!(out.formatted + out.skipped, statements, "{name}");
        assert_eq!(out.skipped, src.matches("ALTER TABLE").count(), "{name}");
        assert!(median < BUDGET, "{name}: median {median:?} over {BUDGET:?}");
    }
}
