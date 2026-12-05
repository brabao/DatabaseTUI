---
title: First steps
description: Start databasetui, try it on a demo SQLite database, run a first query and bring up a network database with Docker.
---

This page takes you from the installed binary to your first query.

## Run

```sh
databasetui
# from a clone: cargo run --release
# or: cargo build --release && ./target/release/databasetui
```

`databasetui --version` and `databasetui --help` (usage and the folders it uses) are the
only options.

## Try it with sample data

To try it with sample data, create a demo SQLite database (50 customers, 1200 orders)
and add it from the Databases panel with `a` (the path may start with `~`; relative paths
are resolved against the current directory):

```sh
scripts/demo-db.sh /tmp/demo.sqlite   # uses sqlite3, or falls back to `cargo run --example demo_db`
```

## Your first query

Press `F6` to choose that connection for the current tab, type
`select * from orders;` and press `F5`. The rows appear in the Result panel; see
[Results](../guides/results.md) for what you can do with them and
[Shortcuts](../reference/shortcuts.md) for every key.

## Try a network database

To try a network database, start one of the servers of `compose.yaml` (Docker with the
Compose plugin) and add a `postgres` connection to host `127.0.0.1`, port `54318`, user
and database `dbtui`, with the password written in `compose.yaml`:

```sh
docker compose up -d --wait pg18   # also: pg13, mysql80, mysql84, mariadb106, mariadb114
```

See [Connections](../guides/connections.md) for the connection form, and the
[Editor](../guides/editor.md) guide for working with SQL files.
