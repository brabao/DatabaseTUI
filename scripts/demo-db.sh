#!/usr/bin/env bash
# Creates a demo SQLite database with `customers` (50 rows) and `orders` (1200 rows).
# Usage: scripts/demo-db.sh <path> [--force]
set -euo pipefail

path=""
force=0
for arg in "$@"; do
  case "$arg" in
    --force) force=1 ;;
    *) path="$arg" ;;
  esac
done
if [ -z "$path" ]; then
  echo "usage: $0 <path> [--force]" >&2
  exit 2
fi
if [ -e "$path" ]; then
  if [ "$force" -ne 1 ]; then
    echo "error: $path already exists (use --force to overwrite)" >&2
    exit 1
  fi
  rm -f "$path"
fi

if command -v sqlite3 >/dev/null 2>&1; then
  sqlite3 "$path" <<'SQL'
CREATE TABLE customers (id INTEGER PRIMARY KEY, name TEXT NOT NULL, email TEXT NOT NULL);
CREATE TABLE orders (
  id INTEGER PRIMARY KEY,
  customer_id INTEGER NOT NULL REFERENCES customers(id),
  total REAL NOT NULL,
  note TEXT,
  created_at TEXT NOT NULL
);
WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 50)
INSERT INTO customers
SELECT i,
       CASE i % 5 WHEN 0 THEN 'Ana Souza ' WHEN 1 THEN 'João Pereira ' WHEN 2 THEN 'Maria Conceição '
                  WHEN 3 THEN 'Zoë Müller ' ELSE 'Łukasz Nowak ' END || i,
       'customer' || i || '@example.com'
FROM n;
WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 1200)
INSERT INTO orders
SELECT i, (i - 1) % 50 + 1, ((i * 37) % 50000) / 100.0 + 5.0,
       CASE WHEN i = 7 THEN 'Gift order' || char(10) || 'Deliver after 6pm' || char(10) || 'Call before arriving'
            WHEN i % 3 = 0 THEN NULL ELSE 'Order note #' || i END,
       printf('2025-%02d-%02d 10:%02d:00', (i - 1) % 12 + 1, (i - 1) % 28 + 1, i % 60)
FROM n;
SQL
else
  cd "$(dirname "$0")/.."
  case "$path" in /*) ;; *) path="$OLDPWD/$path" ;; esac
  cargo run --quiet --example demo_db -- "$path"
fi
echo "created $path"
