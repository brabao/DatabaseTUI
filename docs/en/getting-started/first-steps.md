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

## The welcome screen

The first time databasetui starts, before `config.toml` exists, it opens a welcome screen
with four choices:

- **Language:** English or Português (it starts on your system's language).
- **Theme:** dark or light; pick the one that matches your terminal's background.
- **Keyboard:** standard keys or [Vim mode](../guides/vim-mode.md).
- **Icons:** Nerd Font, Emoji or None, each drawn with its real icons, so you pick the one
  your terminal shows right. Squares in the Nerd Font column mean your terminal has no
  [Nerd Font](../customization/icons.md); in WezTerm, kitty and Ghostty, which ship the Nerd
  Font symbols themselves, that option starts selected.

`↑`/`↓` move between the rows, `←`/`→` choose, `Enter` goes to the next row and, on
**Start**, confirms; a click works too. There is no skipping it: Start creates
`config.toml` with your choices and opens the app. To change them later, edit the file (see
the [configuration reference](../reference/config.md)), or delete it to see the welcome
screen again. `Ctrl+C` leaves without writing anything.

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
docker compose up -d --wait pg18   # also: pg13, mysql80, mysql84, mariadb106, mariadb114, mongo60, mongo80, mongo80-rs
```

For MongoDB, start `mongo80-rs` (it has transactions) and add a `mongodb` connection to port
`27081`, with no user and no password; see the [MongoDB](../guides/mongodb.md) guide.

See [Connections](../guides/connections.md) for the connection form, and the
[Editor](../guides/editor.md) guide for working with SQL files.
