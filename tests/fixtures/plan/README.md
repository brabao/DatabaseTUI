# EXPLAIN fixtures

Real `EXPLAIN` outputs from the server matrix of `compose.yaml`, used by the
plan converter tests. Each file is exactly the text a driver receives: the
single result cell for PostgreSQL, MySQL and MariaDB (without its final
newline), and `id|parent|detail` lines for SQLite.

| Folder | Server (`SELECT version()`) | Estimate | Analyze |
| --- | --- | --- | --- |
| `pg13` | PostgreSQL 13.23 | `EXPLAIN (FORMAT JSON)` | `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)` |
| `pg18` | PostgreSQL 18.7 | same | same |
| `mysql80` | MySQL 8.0.46 | `EXPLAIN FORMAT=TREE` | `EXPLAIN ANALYZE` |
| `mysql84` | MySQL 8.4.13 | same | same |
| `mariadb106` | MariaDB 10.6.28 | `EXPLAIN FORMAT=JSON` | `ANALYZE FORMAT=JSON` |
| `mariadb114` | MariaDB 11.4.14 | same | same |
| `sqlite` | SQLite 3.54.1 (bundled, libsqlite3-sys 0.40.0) | `EXPLAIN QUERY PLAN` | none (SQLite cannot measure a plan) |

Files are named `<query>.<estimate|analyze>.<json|txt>`: `.json` for
PostgreSQL and MariaDB, `.txt` for MySQL (tree text) and SQLite. Queries
(`queries/`): `join`, `aggregate_sort`, `subquery`, `cte`, `union`,
`in_subquery`, `update`. They are portable, so every dialect runs the same
text. `schema.sql` plus `data.<dialect>.sql` build 200 customers, 600 orders
and 1800 order items, followed by `ANALYZE` / `ANALYZE TABLE`, so estimates
are realistic.

The `analyze` capture of `update` runs inside a transaction that is rolled
back. All servers accepted it (MySQL 8.0 and 8.4 included), so there are no
`*.error.txt` files; if a future server refuses, the capture script stores the
server's error text in `update.analyze.error.txt`.

## Recapturing

```sh
scripts/capture-plans.sh                # everything
scripts/capture-plans.sh pg18 sqlite    # some services
```

The script starts the named `compose.yaml` services (never the sshd ones),
loads the schema and writes the files with each container's own client. The
SQLite files come from the ignored `capture_sqlite_plans` test in
`tests/sqlite_driver.rs`. Timings and some estimates vary slightly between
runs, so a recapture produces a noisy diff; do it only when adding a server
or query.
