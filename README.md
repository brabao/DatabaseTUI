<p align="center">
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="assets/brand/logo-wordmark-light.svg">
    <img src="assets/brand/logo-wordmark.svg" alt="DatabaseTUI" width="480">
  </picture>
</p>

<p align="center"><strong>A complete SQL IDE for your terminal, a CLI for your scripts and an MCP
server for your AI.</strong></p>

<p align="center">
PostgreSQL, MySQL, MariaDB, SQLite and MongoDB, in one binary: <code>databasetui</code>.
</p>

<p align="center">
  <a href="https://github.com/brabao/DatabaseTUI/actions/workflows/ci.yml"><img src="https://github.com/brabao/DatabaseTUI/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/brabao/DatabaseTUI/releases/latest"><img src="https://img.shields.io/github/v/release/brabao/DatabaseTUI" alt="Latest release"></a>
  <a href="#license"><img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue" alt="License: MIT OR Apache-2.0"></a>
</p>

Also available in: [Português (Brasil)](docs/README.pt-BR.md).

## Three ways to use it

### TUI: a SQL IDE in your terminal

PostgreSQL, MySQL, MariaDB, SQLite and MongoDB — with an AI agent, autocomplete, EXPLAIN
plans, SSH tunnels and vim mode. A SQL editor with tabs, surrounded by a Files panel, a
Databases panel (the connection tree), an Output panel (the execution history) and a paged
Result grid. [Overview](docs/en/overview.md)

![The SQL IDE: a query in the editor, completion of table names and the plan of an EXPLAIN ANALYZE](docs/media/overview.gif)

### CLI: ready for your scripts

`connections`, `tables`, `describe` and `query` — read-only by default, with JSON, Markdown or
CSV output for the shell, CI and agents. It uses the connections you saved in the TUI.
[Command line](docs/en/guides/cli.md)

```sh
databasetui query -c sales "select * from orders where id = 42"
```

![The CLI: the list of tables, a query from a file printed as Markdown, and a delete refused because the CLI is read-only by default](docs/media/cli.gif)

### MCP: a server for your AI

Claude, Codex, ChatGPT and Grok query your saved connections — writes only if you allow them,
approved one by one. It runs locally, over standard input and output.
[MCP server](docs/en/guides/mcp.md)

```sh
claude mcp add databasetui -- databasetui mcp
```

![An AI agent with the MCP server: it lists the tables, asks for the top customers and asks for approval before it writes a note on an order](docs/media/mcp.gif)

## MongoDB

A MongoDB connection speaks mongosh-style JavaScript: `db.orders.find({status: "paid"})` in
the editor, the documents in the grid or as Extended JSON text, each collection's fields and
indexes in the Databases tree, and the same scripts from the command line and MCP. Autocomplete
knows the fields and the `$` operators, `Ctrl+E` shows a query's plan, and the AI agent works
there too. On a replica set, what you write can wait in a transaction until you commit it. On
production the TUI asks before an operation that drops or empties something, and the command
line and MCP only write when you allow it. If you know SQL, write a `SELECT`: it runs as an
`aggregate`, and a command shows you its JavaScript. MongoDB 6.0 or newer, `mongodb+srv://` and SSH
tunnels included.
[MongoDB](docs/en/guides/mongodb.md), [SQL on MongoDB](docs/en/guides/mongodb-sql.md)

![A MongoDB connection: a collection's fields and indexes in the tree, a find completed and run into the grid, the documents as text, and a count from the command line](docs/media/mongodb.gif)

## What's inside

- **Editor:** tabs and consoles, run the statement under the cursor or a selection, query parameters (`${id}`, `:name`, `$1`, `?`) asked when a query pasted from code runs, run just the subquery or CTE under the cursor, find and replace, a command palette. [Editor](docs/en/guides/editor.md)
- **Results:** one result tab per statement, range selection, copy in eight formats and export. [Results](docs/en/guides/results.md)
- **Connections:** SQLite, PostgreSQL 13+, MySQL 8.0+ and MariaDB 10.6+, with TLS and a real server-side cancel. [Connections](docs/en/guides/connections.md)
- **MongoDB:** MongoDB 6.0+ with mongosh-style scripts, `SELECT` in SQL, documents in the grid or as Extended JSON text, transactions, query plans, and writes that ask first on production when they are destructive. [MongoDB](docs/en/guides/mongodb.md), [SQL on MongoDB](docs/en/guides/mongodb-sql.md)
- **SSH tunnels:** reach a database through a bastion or a chain of them. [SSH tunnels](docs/en/guides/ssh-tunnels.md)
- **Docker containers:** pick a PostgreSQL, MySQL, MariaDB or MongoDB container and the connection is filled in; its published port is looked up again on every connect. [Docker containers](docs/en/guides/connections.md#docker-containers)
- **Transactions:** autocommit or manual mode per tab, with commit and rollback keys. [Transactions](docs/en/guides/transactions.md)
- **Production safety:** production connections confirm destructive statements. [Production safety](docs/en/guides/production-safety.md)
- **Autocomplete and snippets:** keywords, functions, schemas, tables, columns, aliases and `JOIN … ON` clauses, and the fields and operators of MongoDB. [Autocomplete and snippets](docs/en/guides/autocomplete-snippets.md)
- **EXPLAIN:** the plan of a statement as a tree, with `EXPLAIN ANALYZE` that always rolls back (on MongoDB, an explain only reads). [EXPLAIN](docs/en/guides/explain.md)
- **Format SQL:** lays out the file or the selected lines, changing only whitespace and keyword case. [Format SQL](docs/en/guides/format-sql.md)
- **Output and session:** execution history, and tabs, connections and cursors that come back when you reopen the app. [Output and history](docs/en/guides/output-history.md)
- **AI agent:** ask about your data in plain language; the agent explores the database and runs SQL, or MongoDB scripts, read-only, or in a transaction only you commit. Runs on Claude, GPT or Grok with your own key, on hundreds of models through OpenRouter, or on a local model with Ollama. [AI agent](docs/en/guides/ai-agent.md)
- **Command line and AI agents:** `databasetui query -c <connection> "select …"` and `connections`, `tables`, `describe`, read-only by default, JSON for agents. [Command line](docs/en/guides/cli.md)
- **MCP server:** `databasetui mcp` serves your saved connections to Claude, Codex, ChatGPT, Grok and other MCP clients; writes only if you allow them. [MCP server](docs/en/guides/mcp.md)
- **Vim mode and mouse:** an optional vim keymap for the editor, with vim navigation in the panels; clicks, drags and the wheel in the panels and the editor. [Vim mode](docs/en/guides/vim-mode.md), [Mouse](docs/en/guides/mouse.md)
- **Customization:** dark and light themes with your own colors, remappable keys, English and Brazilian Portuguese. [Theme](docs/en/customization/theme.md), [Icons](docs/en/customization/icons.md), [Remapping keys](docs/en/customization/remapping-keys.md), [Language](docs/en/customization/language.md)

## Install

Linux (x86_64 and aarch64, static, any distribution) and macOS (Apple silicon and Intel); on
Android it runs in Termux. The installer picks the binary for your machine, checks its SHA-256
and copies `databasetui` into `~/.local/bin`:

```sh
curl -fsSL https://github.com/brabao/DatabaseTUI/releases/latest/download/install.sh | sh
```

It keeps itself up to date: new releases are installed in the background and the status bar
asks you to restart. Other directories and versions, updates, verifying a release, building
from source, Termux and uninstalling: [Installation](docs/en/getting-started/installation.md).

## First steps

1. Run `databasetui`.
2. Press `F2` to show and focus the Databases panel, then `a` to add a connection.
3. Press `F6` to choose that connection for the current tab.
4. Type `select * from orders;` (or any query) and press `F5` to run the statement under the cursor.
5. Press `F12` to open the help with the shortcuts.

A demo database and a Docker server to try it on: [First steps](docs/en/getting-started/first-steps.md).

## Documentation

One page per topic, in [docs/en](docs/en/) (Portuguese in [docs/pt-BR](docs/pt-BR/)), also
published at <https://brabao.github.io/DatabaseTUI/>. The archives of a release carry only
this README, so read the pages there.

**Start**

- [Overview](docs/en/overview.md) — what DatabaseTUI is, what it can do and which platforms it runs on.
- [Installation](docs/en/getting-started/installation.md) — the one-line installer, verifying a release, building from source, Termux, uninstalling.
- [First steps](docs/en/getting-started/first-steps.md) — run it, open a demo SQLite database, send a first query, start a network database with Docker.
- [FAQ](docs/en/faq.md) — passwords, colors in tmux and SSH, `Ctrl+Alt+L` on KDE, keyboard or mouse only, uninstalling, language, where files live, the AI tab's models, cost and privacy.

**Guides**

- [Connections](docs/en/guides/connections.md) — SQLite, PostgreSQL, MySQL, MariaDB and MongoDB: the connection form, TLS, passwords, testing a connection.
- [MongoDB](docs/en/guides/mongodb.md) — connecting with a URI or Atlas, the shell's methods, documents as a grid or text, transactions, query plans, the AI agent, what may run, the command line and MCP.
- [SQL on MongoDB](docs/en/guides/mongodb-sql.md) — what a `SELECT` may have on MongoDB, its JavaScript, and what is different from a SQL database.
- [SSH tunnels](docs/en/guides/ssh-tunnels.md) — reach a database through a bastion host with the built-in SSH client.
- [Transactions](docs/en/guides/transactions.md) — autocommit and manual modes, commit, rollback and closing with a transaction open.
- [Production safety](docs/en/guides/production-safety.md) — mark connections as production and see where errors happened.
- [Editor](docs/en/guides/editor.md) — tabs, running statements, query parameters, running part of a statement, find and replace, command palette, session and drafts.
- [Autocomplete and snippets](docs/en/guides/autocomplete-snippets.md) — what is suggested and when, and snippets, built-in and your own.
- [Results](docs/en/guides/results.md) — result tabs, selection, copy and export, filtering and searching, the value viewer.
- [EXPLAIN](docs/en/guides/explain.md) — query plans as a tree, and `EXPLAIN ANALYZE` that rolls back (on MongoDB, it only reads).
- [Format SQL](docs/en/guides/format-sql.md) — lay out SQL without changing what it means.
- [Output and history](docs/en/guides/output-history.md) — every run recorded, with row counts, filters and search.
- [AI agent](docs/en/guides/ai-agent.md) — the AI tab: the API key, choosing the model (Anthropic, OpenAI, xAI, OpenRouter or a local one with Ollama), Read-only and Free modes, what goes to the provider and the limits.
- [Command line and AI agents](docs/en/guides/cli.md) — the CLI commands, access rules, passwords from the environment, output formats and exit codes.
- [MCP server](docs/en/guides/mcp.md) — register `databasetui mcp` in an MCP client, its permissions, tools and passwords.
- [Vim mode](docs/en/guides/vim-mode.md) — the vim keymap and what it supports.
- [Mouse](docs/en/guides/mouse.md) — what the mouse does in the panels and the editor.

**Customization**

- [Theme](docs/en/customization/theme.md) — the dark or light palette, the color mode and single colors.
- [Icons](docs/en/customization/icons.md) — emoji, Nerd Font glyphs or no icons.
- [Remapping keys](docs/en/customization/remapping-keys.md) — change any shortcut in `config.toml`; the list of configurable names.
- [Language](docs/en/customization/language.md) — English or Brazilian Portuguese, and how the language is chosen.

**Reference**

- [Keyboard shortcuts](docs/en/reference/shortcuts.md) — every default key, by panel, with the vim and completion keys.
- [Configuration](docs/en/reference/config.md) — every key of `config.toml`, plus `snippets.toml` and `connections.toml`.
- [Files and data](docs/en/reference/files-and-data.md) — where settings, connections, workspace, history and session are kept.
- [Known limitations](docs/en/reference/limitations.md) — what databasetui does not do.

## Website

The same documentation is published at <https://brabao.github.io/DatabaseTUI/>.

## Contributing

Building, testing and the project's conventions are in [CONTRIBUTING.md](CONTRIBUTING.md); the
code's layout is in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md). Changes are listed in
[CHANGELOG.md](CHANGELOG.md), and security reports go through [SECURITY.md](SECURITY.md).

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT)
at your option.
