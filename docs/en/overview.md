---
title: Overview
description: What DatabaseTUI is, what it can do, which platforms it runs on and where to start.
---

**A complete SQL IDE for your terminal.**

PostgreSQL, MySQL, MariaDB, SQLite and MongoDB — with autocomplete, EXPLAIN plans, an AI
agent, SSH tunnels and vim mode.

DatabaseTUI is a terminal database client written in Rust with [ratatui](https://ratatui.rs).
It has a Files panel, a Databases panel (the connection tree), an Output panel (the execution
history) and a paged Result grid around a SQL editor with tabs. The binary is called
`databasetui` (it was `dbtui` during development; to keep typing the short name,
`alias dbtui=databasetui`).

## What it does

- Panels and editor: run the statement under the cursor or a selection, with saved connections, filling in the query parameters of code pasted as is, or just the subquery or CTE under the cursor; see the [Editor](guides/editor.md).
- Results: one result tab per statement, range selection, copy in eight formats and export; see [Results](guides/results.md).
- Connections: SQLite, PostgreSQL 13+, MySQL 8.0+ and MariaDB 10.6+, with TLS and a real server-side cancel; see [Connections](guides/connections.md).
- MongoDB 6.0+: mongosh-style scripts and [`SELECT` in SQL](guides/mongodb-sql.md) in the editor, documents in the grid or as Extended JSON text, transactions, query plans, and writes that ask first on production when they are destructive; see [MongoDB](guides/mongodb.md).
- SSH tunnels: reach a database through a bastion or a chain of them; see [SSH tunnels](guides/ssh-tunnels.md).
- Docker containers: pick a database container and the connection is filled in, its port looked up again on every connect; see [Docker containers](guides/connections.md#docker-containers).
- Transactions: autocommit or manual mode per tab, with commit and rollback keys; see [Transactions](guides/transactions.md).
- Production safety: production connections confirm destructive statements; see [Production safety](guides/production-safety.md).
- Autocomplete and snippets: keywords, functions, schemas, tables, columns, aliases and `JOIN … ON` clauses, and the fields and operators of MongoDB; see [Autocomplete and snippets](guides/autocomplete-snippets.md).
- EXPLAIN: the plan of a statement as a tree, with `EXPLAIN ANALYZE` that always rolls back (on MongoDB, an explain only reads); see [EXPLAIN](guides/explain.md).
- Format SQL: lays out the file or the selected lines, changing only whitespace and keyword case; see [Format SQL](guides/format-sql.md).
- Output and session: execution history, and tabs, connections and cursors that come back when you reopen the app; see [Output and history](guides/output-history.md).
- AI agent: ask about your data in plain language; it explores the database and runs SQL, or MongoDB scripts, read-only, or in a transaction only you commit, on Claude, GPT or Grok with your own key, on any OpenRouter model you choose, or on a local model with Ollama; see [AI agent](guides/ai-agent.md).
- Vim mode: an optional vim keymap for the editor and vim navigation in the panels; see [Vim mode](guides/vim-mode.md).
- Mouse: clicks, double clicks, drags and the wheel in the panels and the editor; see [Mouse](guides/mouse.md).
- Theme: a truecolor theme with a 256-color fallback, a light theme and your own colors; see [Theme](customization/theme.md).
- Icons: emoji, Nerd Font glyphs or none for the trees, tabs and buttons; see [Icons](customization/icons.md).
- Remappable keys: change any shortcut in `config.toml`; see [Remapping keys](customization/remapping-keys.md).
- Languages: the interface is in English and Brazilian Portuguese; see [Language](customization/language.md).

## Platforms

Prebuilt binaries cover Linux (x86_64 and aarch64, static, any distribution) and macOS (Apple
silicon and Intel). On Android it runs in Termux. See [Installation](getting-started/installation.md).

## Start here

- [Installation](getting-started/installation.md), including Android (Termux).
- [First steps](getting-started/first-steps.md): run it, open a demo database and send a first query.
- [Keyboard shortcuts](reference/shortcuts.md).
- [Frequently asked questions](faq.md).
- [Known limitations](reference/limitations.md).
