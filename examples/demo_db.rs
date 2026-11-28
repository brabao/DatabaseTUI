//! Creates the demo SQLite database used in the README (fallback for
//! `scripts/demo-db.sh` when the `sqlite3` CLI is not installed).
//!
//! Usage: `cargo run --example demo_db -- <path>`

use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use sqlx::{ConnectOptions, Connection, Executor};

const NAMES: &[&str] = &[
    "Ana Souza",
    "João Pereira",
    "Maria Conceição",
    "José Álvares",
    "Zoë Müller",
    "Łukasz Nowak",
    "Renée Dubois",
    "Søren Larsen",
    "Chloé Martin",
    "Ítalo Ferreira",
];

#[tokio::main(flavor = "current_thread")]
async fn main() -> anyhow::Result<()> {
    let path = std::env::args()
        .nth(1)
        .ok_or_else(|| anyhow::anyhow!("usage: demo_db <path>"))?;
    let mut conn: SqliteConnection = SqliteConnectOptions::new()
        .filename(&path)
        .create_if_missing(true)
        .connect()
        .await?;
    conn.execute(
        "CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT NOT NULL, email TEXT NOT NULL);
         CREATE TABLE orders (
           id INTEGER PRIMARY KEY,
           customer_id INTEGER NOT NULL REFERENCES customers(id),
           total REAL NOT NULL,
           note TEXT,
           created_at TEXT NOT NULL
         );",
    )
    .await?;
    let mut tx = conn.begin().await?;
    for i in 1..=50 {
        let name = format!("{} {i}", NAMES[(i - 1) % NAMES.len()]);
        sqlx::query("INSERT INTO customers (id, name, email) VALUES (?, ?, ?)")
            .bind(i as i64)
            .bind(name)
            .bind(format!("customer{i}@example.com"))
            .execute(&mut *tx)
            .await?;
    }
    for i in 1..=1200_i64 {
        let note: Option<String> = if i == 7 {
            Some("Gift order\nDeliver after 6pm\nCall before arriving".to_string())
        } else if i % 3 == 0 {
            None
        } else {
            Some(format!("Order note #{i}"))
        };
        sqlx::query(
            "INSERT INTO orders (id, customer_id, total, note, created_at) VALUES (?, ?, ?, ?, ?)",
        )
        .bind(i)
        .bind((i - 1) % 50 + 1)
        .bind(((i * 37) % 50_000) as f64 / 100.0 + 5.0)
        .bind(note)
        .bind(format!(
            "2025-{:02}-{:02} 10:{:02}:00",
            (i - 1) % 12 + 1,
            (i - 1) % 28 + 1,
            i % 60
        ))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    conn.close().await?;
    Ok(())
}
