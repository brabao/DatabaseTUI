# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- MongoDB connections (preview), for MongoDB 6.0 or newer:
  - **Connecting:** MongoDB in the connection form, with a field that fills it from a pasted
    `mongodb://` or `mongodb+srv://` URI (the password goes to the keyring or is asked,
    never to `connections.toml`), TLS with the system's certificates, SSH tunnels that still
    check the server's certificate by its name, and Docker containers.
  - **Editor:** a tab runs mongosh-style JavaScript in an embedded engine: queries,
    aggregations, `use`, `show dbs`, `show collections`, variables and loops, with documents
    in the result grid.
  - **SQL:** a `SELECT` typed on a MongoDB connection runs, translated to an `aggregate`: one
    collection or a `JOIN`, conditions with the `NULL` of SQL, groups and aggregates, `ORDER BY`
    and `LIMIT`. It works in the editor, with highlighting, autocomplete and `EXPLAIN`, in the
    command line, in MCP and for the AI agent, and "Show generated JavaScript" in the command
    palette opens what it became. What cannot be translated with the same meaning is refused,
    with the part and its place.
  - **Autocomplete:** databases, collections and methods and, inside the arguments, the
    collection's fields with their types (from a sample of its documents) and the `$`
    operators of filters, updates, pipeline stages, accumulators and expressions.
  - **Writing:** inserts, updates, replacements and deletes, `bulkWrite`, `findOneAnd*`,
    indexes, collections and views, `$out` and `$merge`. The reply of a write to documents
    opens as text, and the summary and the history count the documents written.
    Outside a transaction each operation is saved on its own: a script that fails or is
    cancelled says how many write operations had completed, since what they wrote stays, and
    whether the one that failed may have changed some documents.
  - **Transactions:** manual mode with `F7` and `F8` on a replica set or a sharded cluster,
    where production connections start in it. The first write opens the transaction, and the
    status bar and the Output say when the server ended it (after about 60 seconds).
    `createIndex`, `drop`, `$out` and the other operations that do not fit in one first commit
    what it holds, and the Output says so. A standalone server has no transactions: its tabs stay in autocommit.
  - **EXPLAIN:** `Ctrl+E` and `Alt+E` show the plan of a `find` or an `aggregate` as a tree and
    never write; `cursor.explain()` returns it as a document in scripts, the command line and
    MCP.
  - **AI agent:** it writes shell scripts, read-only on any server. In Free mode, on a replica
    set or a sharded cluster, its writes wait for your `F7` or `F8`; it asks before each
    operation that a transaction does not take, and the AI tab says which writes were saved,
    which were not and which nobody knows.
  - **Production:** the script stops before each destructive or administrative operation, and
    before any that would save what waits in the transaction, and asks. `y` runs it; `n` or `Esc` ends the script there.
  - **Databases tree:** databases and collections, with each collection's fields (inferred
    from a sample of its documents) and indexes (unique, TTL and partial marked).
  - **Command line:** `query` runs a whole script and returns the last statement's result,
    with what `print` wrote in `log`; `schemas`, `tables` and `describe` list databases,
    collections and their fields; `--url` takes `mongodb://` and `mongodb+srv://`.
  - **MCP server:** `query` and `execute` take a script as `script` or `sql`, each call in a
    fresh context, and `list_connections` says each connection's `language`.
  - **Writing from the command line and MCP:** read-only unless `--write` (and
    `--allow-production` on production, where destructive operations stay refused);
    administrative operations are always refused. On a replica set or a sharded cluster the
    script runs in one transaction. `atomic` in the answer is `false` when something ran
    outside it (a standalone server, changes to the structure (`createCollection`,
    `createView`, `createIndex`, `createIndexes`, `dropIndex`, `dropIndexes`,
    `renameCollection`, `drop`, `dropDatabase`),
    `$out`, `$merge`, capped or time-series collections), so what a failed script wrote may
    stay.
  - **Settings:** `[mongodb]` in `config.toml` sets how many documents are sampled per
    collection (`sample_size`) and the memory and stack a script may use
    (`memory_limit_mb`, `stack_limit_kb`).
  - Guides in English and Portuguese: MongoDB, and SQL on MongoDB.
- A text view of the result (`t` in the Result panel, or its Text button): the rows as JSON,
  after what the statement printed. MongoDB documents show there, and copy and export as
  JSON and JSON Lines, in relaxed Extended JSON (`$oid`, `$date`, …), in the order of their
  keys; the other formats write the grid's text. A MongoDB statement that fails after
  printing something opens in it, with the error at the end.

### Changed

- `describe` (CLI) and `describe_table` (MCP) report each index's TTL and whether it is
  partial (`ttl_seconds` and `partial` in JSON, `TTL 3600s` and `partial` in text).
- JSON from the command line (`--format json`) and from the MCP server keeps each row's keys
  in column order, and the other objects' keys in the order they are built, instead of
  sorting them alphabetically.
- When a statement had already changed data by the time its run was stopped or replaced, the
  status bar says so: `The stopped statement had completed: …`, with what it did.
- The time shown for a query cancelled while it waited for you to load more rows no longer
  counts that wait.
- The MCP server interrupts the calls still running when its client closes the connection,
  and undoes what they were writing, before it exits. A client that sends requests and closes
  the input at once gets the answers of those calls as interrupted: keep it open until they
  arrive.

### Fixed

- AI agent, on MySQL and MariaDB above all: the dialog before a statement could name another
  database than the one where it ran. It now names the one where it runs, and a yes counts only
  for that one: if the session has moved since, nothing runs and the question comes back, and a
  statement is refused when the server does not say which database the session is in.
- The AI agent is told its database after a `USE` of its own, and stays there through a change
  of mode and a lost connection, until you choose a database for the tab (with its transaction
  open, once that ends; on MongoDB, at once). `o` opens a call's console on the database where the
  call ran.
- The time you take to answer the agent's question, and a commit before its statement, no longer
  count in `query_timeout`.
- Two databases chosen for a tab while a statement runs: the tab ends in the last one. One chosen
  just before the connection is lost is kept.
- MCP server: after a query cut at its row limit, the next statement on the same connection
  could fail as cancelled.
- A commit or a rollback sent right after a statement that was waiting for the previous
  result to be released ran before that statement: it said that it had committed, and what
  the statement wrote stayed in an open transaction.

## [0.18.0] - 2026-12-25

### Added

- The AI tab runs on the OpenAI and xAI APIs with your own key (`OPENAI_API_KEY`,
  `XAI_API_KEY` or the system keyring): GPT and Grok without OpenRouter in between.
- The AI tab runs on local models with [Ollama](https://ollama.com): no key, no cost, and
  nothing leaves your machine. The model list shows the installed models that can call tools;
  `base_url` in `[ai.providers.ollama]` points at a server elsewhere.
- The notice of the AI tab says where the data goes with Ollama: nowhere with a local model,
  or to another server or Ollama's cloud, which are asked about on their own.
- The AI agent guide compares the five providers and covers local models: context, what to
  expect from small ones and what to do when something goes wrong.

### Changed

- A search in the model list shows first the providers whose key is in use or in the
  environment.

### Fixed

- In the AI tab, GPT-6.2 Sol went on as if in Read-only mode after you switched to Free: it is
  now told that the mode it starts in can change.
- An answer cut because the model's context is full says so.

## [0.17.0] - 2026-12-25

### Added

- The AI tab runs on [OpenRouter](https://openrouter.ai) too, with a key of its own
  (`OPENROUTER_API_KEY` or the system keyring): any of its models that can call tools (GPT,
  Grok, Gemini, DeepSeek…) can be the agent. The Anthropic API stays the default.
- "AI: choose the model" in the command palette, and a `❖` button in the AI tab: a list with
  search, each model's context and price, and the ones that did well in our tests first.
  The choice is kept for the next runs; changing it starts a new conversation. Remappable
  as `choose_ai_model` under `[keys]`.
- The first-use notice of the AI tab is asked per provider: accepting it for Anthropic does
  not accept it for OpenRouter, which passes the data on to the company that runs the model.
- When the provider account has no credit for an answer, the AI tab says so.
- The AI agent guide has a quick start for each provider, a tour of the model list and a
  table of what to do when something goes wrong; the FAQ covers models, cost and privacy.

### Fixed

- In the AI tab with no API key, `Enter` opens the key dialog with nothing typed too, as the
  panel says.

## [0.16.0] - 2026-12-17

### Added

- In the Databases panel, `n` (or the new `❯` button on the panel's top border) opens a new
  console already bound to the selected connection and focuses it. On a database, schema
  or table row the console uses that row's database (on MySQL and MariaDB, the schema);
  on the connection's own row, the connection's configured database.
  Remappable as `new_console` under `[keys.databases]`.

## [0.15.0] - 2026-12-16

### Added

- The AI agent's Free mode no longer holds row locks indefinitely: the server ends an agent
  transaction left idle for 10 minutes (PostgreSQL's `idle_in_transaction_session_timeout`,
  MariaDB's `idle_transaction_timeout`), rolling it back, and the status bar and the agent
  are told. The agent's statements wait at most 10 seconds for a lock (`lock_timeout`;
  `innodb_lock_wait_timeout` and `lock_wait_timeout` on MySQL and MariaDB) instead of
  queueing other sessions behind them. A stricter value set on the server stays, and the
  agent cannot change these settings.

### Fixed

- PostgreSQL: a session the server ended for being idle in a transaction
  (`idle_in_transaction_session_timeout`) or idle (`idle_session_timeout`) is reported as a
  lost connection, with its transaction rolled back, instead of as an error of the next
  statement on a connection that no longer works.

## [0.14.0] - 2026-12-16

### Added

- Run marks in the editor: after a run, each statement that ran shows a mark beside its line
  number: `✓` done, `✗` error, `⊘` cancelled, and a spinner while it runs. A selection with
  several statements marks each one. The marks show the tab's last run only and go away as
  soon as the text changes. The line number column is one cell wider to hold them.

## [0.13.0] - 2026-12-16

### Added

- Visual modes in the result grid with the vim keymap: `v` selects a range of cells, `V`
  whole rows and `Ctrl+v` whole columns (every loaded row). Movement keys, counts and
  search jumps extend the selection, `o` goes to its other corner, `y` copies it and goes
  back to normal mode, and `Esc` or the same key again leaves it. Leaving the panel keeps
  the mode and its selection for when you come back. The status bar shows the grid's
  mode (NORMAL, VISUAL, VISUAL LINE, VISUAL BLOCK) while it has the focus.

### Changed

- With the vim keymap, moving the focus from the editor to a panel, or switching tabs,
  ends an insert in the tab you leave as `Esc` does (a count or a block insert is
  applied, one undo step). A visual selection stays for when you come back. A dialog
  keeps the mode. The status bar shows the focused panel's mode. Before, the editor
  stayed in insert mode and the status bar kept saying INSERT over the panels.

## [0.12.0] - 2026-12-11

### Added

- A welcome screen on the first start: when `config.toml` does not exist, databasetui asks
  for the language (English/Português), the theme (dark/light), the keyboard (standard/Vim)
  and the icons, drawing the Nerd Font, Emoji and None sets side by side with their real
  glyphs so you pick the one your terminal shows right (squares mean no Nerd Font). The
  screen changes language and colors as you choose, works with the keyboard and the mouse,
  and cannot be skipped: Start creates `config.toml` with your choices and opens the app.
  The language starts on the system's, the theme on light when `COLORFGBG` says the
  background is light, and the icons on Nerd Font in WezTerm, kitty and Ghostty, which ship
  the Nerd Font symbols themselves. Delete `config.toml` to see it again; the CLI and the MCP
  server never show it.

## [0.11.0] - 2026-12-11

### Added

- Connections from Docker containers: when Docker runs a PostgreSQL, MySQL or MariaDB
  container, the connection form starts with an Origin row (`✎ manual` / `🐳 docker`).
  Choosing `docker` lists the containers (running first, with the Compose project and
  service, the image and the published address); picking one fills in the type, host, port,
  user, password and database from the container, each value showing the variable it came
  from. Containers that publish no port are shown in grey and cannot be picked.
- The connection remembers the container (`[connection.docker]` in `connections.toml`: the
  Compose project and service, or the container's name) and asks Docker for its published
  port on every connect, in the TUI, the CLI, the MCP server and exports, so a port that
  changes on every `docker compose up` keeps working. The saved host and port are a fallback
  for when Docker cannot be asked. A missing or stopped container, or one that does not
  publish its port, gets a clear message, and the code `docker` in the CLI and MCP.
  databasetui never starts or stops containers. `DATABASETUI_DOCKER` runs another program,
  such as `podman`.
- Engine icons on the form's Type row and in Choose connection (`F6`); a `🐳` after the
  name of a connection that follows a container in the Databases tree, `F6` and the editor's
  header. `databasetui connections` and the MCP `list_connections` gain a `docker` column.

## [0.10.0] - 2026-12-10

### Added

- Automatic updates: the TUI checks GitHub for a new release a few seconds after it opens
  and every six hours while open (at most once an hour across copies), downloads it in the
  background, checks it like `install.sh` does (SHA-256 against the release's `SHA256SUMS`,
  only the expected files in the archive, the new binary must run and report its version)
  and puts it in place of the running binary, in the same folder. The status bar then says
  to restart, and a `↑ X.Y.Z · restart` mark stays on its right side. Copies installed with
  `cargo install` and folders that cannot be written only get a notice with what to run;
  development builds never check, nor do the CLI commands and the MCP server.
- `databasetui update` installs the latest release right away; `--check` only says whether
  there is one.
- `updates` in `config.toml`: `"auto"` (default), `"notify"` (only tell) or `"off"`.

## [0.9.0] - 2026-12-10

### Added

- Connection groups: a connection can have a group, such as the company or client it is
  for (`group = "Acme"` in `connections.toml`, the Group field in the form). The Databases
  tree shows each group as a folder, groups first and then the connections without one;
  Choose connection (`F6`) lists them under their group, and `→` in the form completes a
  group that already exists. Groups ignore case.
- `--group` in the command line: `connections --group Acme` lists one group, and `-c` with
  `--group` finds the connection inside it. A connection in a group reads its password from
  `DATABASETUI_PASSWORD_<GROUP>_<NAME>` first.
- `databasetui mcp --group Acme` isolates the MCP server to the connections of one or more
  groups (comma-separated): the agent cannot list or reach the others. Without it, each
  tool takes an optional `group`, and the server tells the agent that groups are usually
  companies or clients.

### Changed

- Two saved connections with exactly the same name are now an ambiguity error that names
  them, in the command line and in the MCP server, instead of picking the first: give the
  group or the id. The hint for two connections that share a password variable suggests
  putting one of them in a group.
- Site: the landing page presents the three ways to use databasetui. The opening cycles
  through them: its phrase is retyped for the TUI, the CLI and the MCP server, and three tabs
  switch the demo, with new recordings of the CLI and of an AI agent using the MCP server.
  The page is now three chapters, CLI, MCP and TUI, each opening with a link to its guide;
  the CLI and MCP chapters have three sections each.
- README: opens with the three ways to use databasetui, the TUI, the CLI and the MCP server,
  each with a line, a sample command, its recording and a link to its guide, in English and
  Portuguese.

## [0.8.0] - 2026-12-10

### Added

- MCP server for AI agents: `databasetui mcp` serves the saved connections to MCP clients
  (Claude Code, Claude Desktop, Codex and the ChatGPT desktop app, Grok CLI and others)
  over standard input and output, with the tools `list_connections`, `list_schemas`,
  `list_tables`, `describe_table`, `query` and `execute`. Read-only unless the server is
  started with `--write`; production connections also need `--allow-production`, and
  destructive statements stay refused there. Writes are a tool of their own, so a client
  can ask before each one. `--connections` limits what the server sees, `--max-rows` and
  `--timeout` bound each call, and connections and SSH tunnels stay open between calls.
  Passwords come from `DATABASETUI_PASSWORD_<NAME>` or the keyring. Speaks both the
  `initialize` protocol revisions and the stateless 2026-07-28 one. Runs are recorded in
  the Output, marked `[MCP]`.

### Security

- `p521` 0.14.1 and `ecdsa` 0.17.1, for RUSTSEC-2026-0662 (SSH keys).

## [0.7.0] - 2026-12-10

### Added

- Command-line mode for scripts and AI agents: `databasetui connections`, `schemas`,
  `tables`, `describe` and `query -c <connection> "<sql>"`, with the TUI unchanged when
  run without arguments. Read-only by default (the session itself is read-only);
  `--write` allows writes, and on production connections also needs
  `--allow-production`, while destructive statements stay refused there. Passwords come
  from `--password-stdin`, `DATABASETUI_PASSWORD_<NAME>` or the keyring, never the command
  line; `--url` connects without a saved connection. Output as an aligned table on a
  terminal and JSON otherwise (`--format` for CSV, Markdown and more), `--limit` (200 by
  default), `--timeout`, JSON errors with stable codes and distinct exit codes. Runs are
  recorded in the Output, marked `[CLI]`.

## [0.6.0] - 2026-12-09

### Added

- Selection totals: with several cells of the result grid selected, the status bar shows
  their sum, average, minimum, maximum and count. Integers and `DECIMAL`/`NUMERIC` add up
  exactly; `NULL` is skipped. Only loaded rows count, and the totals say so
  (`partial: loaded rows only`) while the result has more rows in the database.
- A click on a column header selects the whole column (`Shift`+click: the columns up to
  it); `Ctrl+Space` (`select_column` in `[keys.result]`) does the same from the keyboard.

## [0.5.0] - 2026-12-09

### Added

- Running part of a statement: with the cursor inside a subquery or a CTE body, `F5` (and
  the EXPLAIN keys) asks which part to run: the innermost part, each one
  around it, or the whole statement, with the part in focus highlighted in the editor. The
  part runs exactly as written. `[execution] inside_statement` in `config.toml` picks
  `"ask"` (the default), `"smallest"` or `"largest"` (the whole statement, as before).

### Changed

- Releases: merging a pull request that bumps the version in `Cargo.toml` now tags the
  merged commit, builds, attests and publishes the release and deploys the site, with no
  manual step (`tag-release.yml`). A tag pushed by hand still creates a draft for review.

## [0.4.0] - 2026-12-08

### Added

- Query parameters: running a statement that holds `${expr}` (a TypeScript template string),
  `:name`, `$1`, `?` or `#{name}` first asks for their values in a Parameters dialog, then runs
  it with the values in place, as typed, while the editor keeps the text as pasted. Each
  parameter is asked once per run and offered with the value typed last; the editor colors
  parameters, and `[parameters]` in `config.toml` picks the formats per engine. `?` is never a
  parameter in PostgreSQL (a JSON operator there), nor `#{name}` in MySQL and MariaDB.

### Changed

- Site: the landing page goes from the opening straight to the feature sections, without
  the wall of feature tiles that repeated them. The AI agent is the first of them, in the
  same layout as the others, and the "One-line install" section is gone: the Install
  section at the end of the page covers it.
- Site: the editor section of the landing page and the README mention query parameters.

## [0.3.1] - 2026-12-08

### Fixed

- When an agent statement leaves its transaction aborted or ended (a PostgreSQL error in a
  transaction, a MySQL deadlock), the agent hears that the transaction was rolled back with
  that statement's error, and the app's rollback runs before the agent's next statement. The
  database session now reports a failed statement's transaction state before the failure;
  before, the agent's next statement could be sent first and be undone by the rollback.
- In Portuguese, the agent mode button's tooltip names the mode as the button does ("Leitura",
  "Livre"), not in English.
- Every hovered button is drawn inverted: the editor tab's close, new tab and save buttons, the
  connection and transaction in the editor's header and the find bar's buttons too, as the
  panels' icon bars already were.
- A button under the completion list shows no tooltip.
- A tooltip's border stays whole when its edge falls on half of an emoji.
- A tooltip with no icon (the transaction mode's) starts at its padding, with no extra blank.
- The status bar cuts a long message between emoji, never inside a joined emoji or one with a
  variation selector, so it no longer runs past its width.
- With `icons = "nerd"`, the result summary in the status bar (✓, ■, ✗) uses Nerd Font glyphs
  like the rest of the interface.

## [0.3.0] - 2026-12-08

### Added

- Clickable buttons: with `mouse = true` the editor, Files, Databases, the dock (result,
  plan, Output, AI) and the find bar get icon buttons on their top borders that do what
  their keys do, and the tabs get `×` and `+`. Hovering a button shows a tooltip with its
  name, key and what it does (the terminal's pointer-motion mode is on only while the
  buttons are shown). Disabled buttons are dim. `buttons = false` in `config.toml`, or
  "Show/hide buttons" in the palette, hides them.
- Dialogs have clickable buttons, clicking a connection-form field focuses it, and
  Export / Copy as can be driven by the mouse (format, scope, headers), also with
  `buttons = false`.
- The AI tab has Commit and Rollback buttons while the agent's transaction is open.
- `icons = "emoji"` (default), `"nerd"` or `"none"` in `config.toml`: engine icons
  (🐘 🐬 🦭 🪶) in the editor header and the Databases tree, 🛢️ databases, 📁/📂 schemas and
  📄 files and tabs; `"nerd"` uses Nerd Font glyphs for these and for the buttons, `"none"`
  draws no tree or tab icons for terminals that show emoji badly.
- Site: the AI agent has a section of its own right after the opening, with a recording of
  the agent finding the missing index of a slow query, measuring before and after on the
  database, and leaving the commit to you. Every demo was re-recorded with the new look.
- `demo` cargo feature (recordings only, not in release builds) and `demos/ai_replay.py`,
  which replays a scripted conversation as the Anthropic API so that the AI demo can be
  recorded again without a key; the figures it shows come from the database.

### Changed

- A tab shows only its file. The editor's top border shows the engine, the connection and
  database (click to choose), the open transaction and the editor's buttons.
- The status bar shows the message or hint on the left and the panel toggles
  `▤ ⛁ ▦ ▭ ✦  ⤢  ≡ ?` on the right (click to show or hide a panel). The result summary
  (rows · time) moved there from the Result title, and the plan and running timings with it.
- The AI tab's header shows provider · model; the mode and the agent's transaction moved to
  its button and the status bar, which says "1 change" for a single change.
- The find bar's options and navigation are `Aa W .*  ↑ ↓  ×`, without brackets.

### Fixed

- Emoji and other wide glyphs no longer leave stale text beside them or push the next cell
  one column to the right in terminals such as xterm.js.

## [0.2.0] - 2026-12-07

### Added

- AI agent: an AI tab in the bottom dock (`Alt+5`) with one conversation per editor tab. The
  agent explores the connection's structure, reads the editor's context and runs SQL,
  streaming its answer and showing every call, which also goes to the Output history marked
  as the agent's. Talks to the Anthropic API (rustls, no OpenSSL); the key comes from
  `ANTHROPIC_API_KEY` or the system keyring (dialog in the palette), and a notice about what
  is sent to the provider is accepted once per connection (`ai_notice_accepted`).
- Read-only mode (the default), enforced by the database: read-only transactions on
  PostgreSQL, MySQL and MariaDB, a read-only open on SQLite, plus a statement guard.
- Free mode: the agent's writes stay in a transaction that only the user commits (`F7`) or
  rolls back (`F8`); MySQL implicit commits and destructive statements on production
  connections ask first. On PostgreSQL each statement runs under its own savepoint, so an
  error undoes only that statement.
- The agent runs one statement per call: its session pins how the server reads quotes and
  backslashes (`sql_mode` on MySQL and MariaDB, `standard_conforming_strings` on
  PostgreSQL), the server parses each statement before it runs, and statements that change
  those settings, the client character set or `autocommit` are refused.
- `[ai]`, `[ai.providers.<name>]` and `[ai.agent]` settings and the `[keys.ai]` table.

### Documentation

- A logo (mark and wordmark, dark and light), favicon and social preview in `assets/brand/`.
- The documentation is split into one page per topic, in English (`docs/en/`) and Brazilian
  Portuguese (`docs/pt-BR/`): overview, installation (with Android/Termux), first steps, FAQ,
  guides, customization and reference, including every key of `config.toml`.
- Short READMEs that link to every page, in both languages.
- A guide to the AI agent in both languages (`docs/*/guides/ai-agent.md`), and its limits in the reference pages.
- A documentation website at <https://brabao.github.io/DatabaseTUI/>, built from the same pages.

### Security

- `serde_json` 1.0.157, for RUSTSEC-2026-0649 and RUSTSEC-2026-0650 (the agent parses JSON
  that comes from the provider).

## [0.1.0] - 2026-12-05

### Added

- Crate scaffold, open source foundation, i18n (`en`, `pt-BR`) and application paths.
- Milestone M1: terminal UI with Files, Databases, Result and Output panels, and focus/panel toggles.
- SQL editor tabs with syntax highlighting, files in a workspace folder, and per-tab connections.
- SQLite support: saved connections (no passwords), metadata tree (tables, views, columns, keys, indexes).
- Run the statement under the cursor or a selection, with cancellation and a paged result grid (500 rows per page).
- Execution history in the Output panel, persisted in `history.sqlite` (5,000 entries).
- Help dialog and status bar generated from the global shortcut table.
- `scripts/demo-db.sh` and `examples/demo_db.rs` to create a demo SQLite database.
- Milestone M2, editor and result productivity:
  - One Result tab per statement of a multi-statement run that returns rows or fails,
    switched with `[` / `]`.
  - Command palette (`Ctrl+P`) with fuzzy matching over every action.
  - Range selection in the Result grid (`Shift`+movement, `Ctrl+A`) and copy (`y`,
    `Ctrl+C`; `Y` to choose the format) in eight formats: CSV, TSV, JSON, JSON Lines,
    Markdown, SQL INSERT, HTML and aligned text.
  - System clipboard through OSC 52 and `arboard`, with `clipboard = "auto" | "osc52" |
    "system"` in `config.toml`; `Ctrl+V` pastes from the system clipboard.
  - Export of a result to a file (`e`), written in the background through a `.part`
    file; "all rows" re-runs a read-only query on a new connection to the connection that
    produced the result and streams it.
  - Text viewer (`Enter`) for the whole value of a cell and for the SQL of an Output
    entry, with line wrapping and pretty-printed JSON.
  - Output: filter by current tab or the tab's connection (`f`), search (`/`), view the
    full SQL (`v`) and copy it (`y`).
  - Find and replace in the editor (`Ctrl+F`, `Ctrl+H`) with case, whole-word and regex
    options and replace-all as one undo step; while the bar is open, `Ctrl+C`, `Ctrl+X`
    and `Ctrl+V` act on its field and `Delete` never edits the SQL.
  - `config.toml` settings (`language`, `clipboard`, `[editor]`) and `.editorconfig`
    support (`indent_style`, `indent_size`, `tab_width`, `insert_final_newline`,
    `trim_trailing_whitespace`) for files in the workspace.
  - Files remember their connection (`file-connections.toml`).
  - Session restore (`session.toml`: tabs, connections, cursors, panels) and automatic
    drafts of unsaved tabs (`drafts/`), recovered after a crash. A second instance over
    the same data folder (`instance.lock`) warns and saves no session or drafts, so it
    never overwrites the first one's.
  - Documentation of every M2 feature in the READMEs, plus a test that keeps the README
    shortcut tables in sync with the binding table.
- Milestone M3, vim mode:
  - `keymap = "standard" | "vim"` in `config.toml`, and "Toggle standard/vim keymap" in
    the command palette (for the current run only; palette-only actions are listed in
    `Action::PALETTE_ONLY`).
  - A vim engine for the editor (`editor::vim`, one state per tab plus the state vim
    shares between tabs): normal, insert, visual, visual line and visual block modes;
    motions with counts; the `d`, `c` and `y` operators and the editing commands;
    text objects (words, quotes with SQL's doubled-quote escape, brackets, paragraphs);
    `u` / `Ctrl+r`; `.`; `gv`; and `<Space>r` to run.
  - One unnamed register that also fills the clipboard; `p` / `P` read the clipboard, so
    text copied elsewhere pastes too.
  - Visual block with `I`, `A` (also after `$`), `c`, `r`, case changes, block yank and
    block put.
  - Search with `/`, `?`, `n`, `N`, `*` and `#` (the `regex` crate syntax plus `\<`,
    `\>`, `\c`, `\C`), with the matches highlighted until `:noh`.
  - `:` commands: `:w`, `:w {file}`, `:q`, `:q!`, `:wq`, `:x`, `:e {file}`, `:{N}`,
    `:[range]s/pattern/replacement/[flags]` and `:noh`.
  - The mode label in the status bar and on the editor border, the pending keys, and the
    terminal cursor shape following the mode (restored on exit).
  - Vim navigation in the Files, Databases, Result and Output panels (`h j k l`, `gg`,
    `G`, `{n}G`, `0`, `^`, `$`, `Ctrl+d` / `Ctrl+u`, counts); with vim, `Esc` in a panel
    cancels what is pending and keeps the focus.
  - `/` filters the Files tree (the whole workspace, up to 10,000 entries) and the
    Databases tree (the loaded nodes), keeping the ancestors of each match.
  - `/` searches the loaded cells of the Result grid, with `n` / `N` and the matches
    highlighted; `Ctrl+A` in the grid is an action of the binding table.
  - Help sections for Files, Databases, Navigation and, with vim on, Vim; the README
    tables of all of them are checked against the code.
  - Documentation of the vim mode in the READMEs, `docs/ARCHITECTURE.md` and
    `CONTRIBUTING.md`.
- Milestone M4, PostgreSQL, MySQL and MariaDB:
  - PostgreSQL (13+), MySQL (8.0+) and MariaDB (10.6+) drivers on `sqlx`: user statements
    run through the text protocol (unknown types show as text), metadata through
    prepared catalog queries (`pg_catalog`, `information_schema`), with schemas, tables,
    views, columns, indexes and foreign keys. MySQL and MariaDB sessions keep the
    server's `sql_mode` and time zone.
  - Network connection fields in `connections.toml` and the form: host, port, user,
    database, password mode (`keyring`, `ask`, `none`), TLS (`disable`, `prefer`,
    `require`, `verify-ca`, `verify-full`, with an optional CA file) and the
    transaction mode (`default`, `auto`, `manual`). Older files read unchanged.
  - "Test connection" (`Ctrl+T` in the connection form), in the background and
    cancellable with `Esc`.
  - Passwords in the system keyring (Secret Service on Linux, in pure Rust; Keychain on
    macOS) with a memory-only fallback and a one-time warning when there is no keyring,
    a password dialog that retries the action that needed the connection, and a
    `Secret` type that never prints and wipes its memory on drop. `PG*` environment
    variables and `.pgpass` are ignored.
  - `connect_timeout_secs` in `config.toml` (10 seconds by default); the keyring, the
    cancel connection and commit/rollback on close have their own time limits.
  - The PostgreSQL databases in the Databases tree, each with its own metadata
    connection; metadata keyed by connection and database.
  - A connection and a database per tab (`F6` picks both), shown as
    `[connection/database]` on the tab, remembered by files and the session; `USE`
    follows on MySQL and MariaDB.
  - Warnings for servers older than the minimum versions and for a MariaDB saved as
    MySQL (or the other way round).
  - Native cancellation tied to the running statement (`pg_cancel_backend`,
    `KILL QUERY`) and awaited before the next statement; results still being paged are
    released by cancelling, or by draining inside a PostgreSQL transaction.
  - Transactions: autocommit and manual mode per tab ("Toggle autocommit/manual" in the
    palette), `F7` commit and `F8` rollback, the `TX`, `TX!`, `TX?` and `MANUAL`
    indicators, a transaction tracker for network servers (`db::tx::Tracker`) with a
    server sync on MySQL and MariaDB, and the refusal of PostgreSQL statements that
    cannot run inside an open transaction.
  - Closing a tab, `:q`, switching its connection or database, editing or deleting its
    connection, switching its mode and quitting ask to commit or roll back an open
    transaction; `:q!` rolls back.
  - Production connections: a red `●` on the tree and the tabs, manual mode by default,
    and a confirmation before destructive statements (`DELETE`/`UPDATE` without a
    top-level `WHERE`, `DROP`, `TRUNCATE`, also inside CTEs and `EXPLAIN ANALYZE`).
  - Error positions: the status bar shows `Line L, column C`, the history keeps the
    statement offset and the error position, and `Enter` on an Output error goes to it
    (`o` opens the SQL in a new console).
  - A lost connection frees the tab, says whether an open transaction was lost, and the
    next run reconnects.
  - `compose.yaml` with PostgreSQL 13 and 18, MySQL 8.0 and 8.4 and MariaDB 10.6 and
    11.4, `scripts/it.sh` and the network integration tests (`tests/net_*.rs`, run with
    `DBTUI_IT=1`), also in a CI job.
  - Documentation of the network databases, transactions, production connections and
    error positions in the READMEs, `docs/ARCHITECTURE.md` and `CONTRIBUTING.md`.

- Milestone M5, SSH tunnel:
  - SSH tunnels for PostgreSQL, MySQL and MariaDB connections (`[connection.ssh]`): the
    SSH connection is opened in-process (`russh`) and the driver talks to a private Unix
    socket; one shared tunnel per connection, closed after a minute without use.
  - An OpenSSH-compatible `~/.ssh/config` resolver (`Host`, `Match`, `Include`, tokens,
    `ProxyJump`, `ProxyCommand`, `IdentityFile`, `known_hosts` options and more), with
    warnings for what is not supported; `LocalForward` suggests the database host and port.
  - Authentication by ssh-agent, key files (with passphrase and certificates), password and
    keyboard-interactive, with live questions in dialogs.
  - `known_hosts` support with an unknown-host dialog (`y` trusts, `Enter` never does); a
    changed host key is always an error.
  - SSH fields in the connection form (tunnel, host, user, port, key, secrets) with a
    preview of what `ssh_config` gives, and `SSH ok …` in Test connection.
  - SSH passwords and passphrases in the keyring, in memory or not kept, per connection.
  - `RevokedHostKeys` and `KnownHostsCommand` (any value but `none`) refuse the connection
    instead of being ignored; the warnings of a tunnel just established (logins and
    `ssh_config`) show once in the status bar; SSH dialogs ignore input for 300 ms after
    they appear.
  - `ssh-bastion` and `ssh-inner` services in `compose.yaml`, an in-process SSH server
    for tests and `tests/net_ssh.rs`; documentation in the READMEs, `docs/ARCHITECTURE.md`,
    `CONTRIBUTING.md` and `SECURITY.md`.
- Milestone M6, autocomplete and snippets:
  - A suggestion list in the editor, with the standard keymap and in vim's insert mode:
    keywords, functions, schemas, tables, views, columns, aliases and whole `JOIN … ON`
    clauses built from foreign keys. It opens by itself 60 ms after the last key
    (`[completion] auto_open`, `auto_open_delay_ms`) or with `Ctrl+Space` / `Ctrl+@`;
    `Enter` / `Ctrl+Y` accept, `Tab` accepts and replaces the rest of the word,
    `↑` `↓` `Ctrl+N` `Ctrl+P` move, `Esc` / `Ctrl+E` close only the list.
  - A token-based analyzer (`sql::complete`) that follows subqueries, CTEs, derived tables
    and aliases and works on incomplete statements, with ranking (FK joins, query columns
    and aliases, search-path tables, snippets, functions, keywords, other columns), fuzzy
    matching with camelCase word starts, `alias.column` for ambiguous columns and quoting
    per dialect with per-dialect reserved words (on MySQL the union of MySQL 8.4 and
    MariaDB). `[completion] keyword_case` = `preserve`, `upper` or `lower`.
  - Snippets with placeholders, mirrors and a live session (`Tab` / `Shift+Tab`), expanded
    from the list or by prefix + `Tab` where snippets are offered; 13 built-ins (`sel`,
    `selw`, `selc`, `cnt`, `ins`, `upd`, `del`, `cte`, `join`, `ljoin`, `grp`, `ord`,
    `case`) and a user `snippets.toml` in the config folder (optionally per dialect),
    reloaded with "Reload snippets" in the command palette.
  - Background metadata for completion that never prompts: a quiet load uses an SSH tunnel
    only if one is open and shows `metadata: Ctrl+Space to connect` when a password is
    missing; `Ctrl+Space` and "Reload metadata" ask, and report a connection failure once in
    the Output. The metadata reloads after a successful DDL (after the Commit in manual
    mode, and at once on MySQL and MariaDB).
  - The Output keeps warnings (`warning` status): the snippets file, completion metadata
    that failed, and the logins and `ssh_config` warnings of a new SSH tunnel.
  - The help (`F12`) and the READMEs list the completion keys, and the Autocomplete and
    snippets section documents triggers, ranking, snippets, `[completion]` and the
    metadata rules; `docs/ARCHITECTURE.md` has a Completion (M6) section.
  - `tests/complete_bench.rs` (ignored): a list on 10,000 tables of 20 columns must take
    5 ms or less; `CONTRIBUTING.md` says how to run it and how to add keywords,
    functions and snippets.
- Milestone M7, EXPLAIN and SQL formatting:
  - `Ctrl+E` (`<Space>e` in vim) explains the statement under the cursor or the selected
    statements, and `Alt+E` (`<Space>E`) runs `EXPLAIN ANALYZE`. The result is a **Plan** tab
    with a collapsible tree (operation, object, cost, rows estimated and real, loops, time
    and share), the most expensive node highlighted, row counts off by 10x or more marked,
    a details dialog (`v`), the raw text the database returned (`r`, scrollable) and a copy
    key (`y`). The tab adapts to 80 columns. PostgreSQL 13+ (`FORMAT JSON`), MySQL
    (`FORMAT=TREE`, `EXPLAIN ANALYZE`; raw JSON before 8.0.16), MariaDB 10.6+
    (`FORMAT=JSON`, `ANALYZE FORMAT=JSON`) and SQLite (`EXPLAIN QUERY PLAN`, no ANALYZE).
    The converters never fail: a plan they cannot read shows its raw text with a note.
    A MySQL statement the tree cannot show (a single-table `UPDATE` or `DELETE`, and on
    8.0 an `INSERT … VALUES`, answered with `<not executable by iterator executor>`) gets
    its `EXPLAIN FORMAT=JSON` estimate instead.
  - `EXPLAIN ANALYZE` always rolls back, on success, on an error and on `F9`: inside its own
    transaction or, when the tab has one open, inside the `dbtui_explain` savepoint. It asks
    before running anything that is not a read-only `SELECT` (and warns that MyISAM and
    MEMORY tables are not undone). An explain is a run: `F9` cancels it, it replaces the
    result tabs, and it is an entry in the Output (`plan`); error positions point into your
    statement.
  - Format SQL with `Ctrl+Alt+L` or `Alt+Shift+F` (the first is the screen lock of KDE, Xfce
    and Cinnamon), the command palette, vim's `<Space>f` and the new `=` operator (`==`,
    `=ip`, `=G`, visual `=`, repeated by `.`). A compact layout: clauses on their own lines
    and lists broken only when they do not fit in `max_line_length`. It works on the file or
    the selected lines, honors `.editorconfig` (`indent_style`, `indent_size`, `tab_width`,
    `max_line_length`), is one undo step and keeps the cursor on its token. A token guard
    checks every statement, so only whitespace and keyword case change; unsupported
    statements and compound `BEGIN … END` bodies stay as they were. Lines whose first one
    starts inside a string or comment are not formatted (the status bar says so). New
    `[format]` in `config.toml`: `keyword_case` (`upper` by default),
    `lines_between_statements` and `max_line_length` (120 by default).
  - An incremental per-line token cache (`editor::tokens::TokenCache`) over a resumable
    lexer (`tokenize_from`): highlighting, "statement under the cursor" and completion no
    longer tokenize the whole buffer on every key. A key in a 10,000-line (1 MB) file takes
    about 60 microseconds (median) to update the tokens and find the statement.
  - New lexer keywords (`DUPLICATE`, `FETCH`, `LOCKED`, `NEXT`, `NOWAIT`, `ONLY`, `SHARE`,
    `SKIP`, `WITHIN`, `ZONE`, `CUBE`, `CURRENT`, `GROUPING`, `ROLLUP`, `SEPARATOR`, `SETS`).
  - The help, the READMEs and the palette list the new keys; `docs/ARCHITECTURE.md` has an
    "EXPLAIN and formatting (M7)" section and `CONTRIBUTING.md` explains the plan fixtures
    and the two benches (`tests/editor_bench.rs`, `tests/format_bench.rs`, ignored).
- Milestone M8, polish:
  - The mouse (`mouse = true` by default; `false` leaves the terminal's own selection):
    click, double click, drag and wheel in the panels, tabs, dividers and dialogs, the
    same actions as the keys; in the editor, click, drag, word and line selection, with
    Neovim's behaviour in vim mode (a click in insert ends the insert so far as one undo
    step and `.`, `Shift`+click extends) and a clickable completion list.
  - Resizable panels: `Alt+Shift`+arrows or dragging a divider (double click or "Reset
    layout" in the palette restores the defaults), saved in `session.toml`; the tabs bar
    shows `‹` and `›` when tabs are hidden.
  - A truecolor theme with a hand-picked 256-color fallback (detected from `COLORTERM` and
    `TERM`, or `[theme] colors`), a light theme (`[theme] name = "light"`) and per-color
    overrides; a bad value warns and never resets the rest of `config.toml`.
  - Remappable shortcuts: `[keys]`, `[keys.files|databases|result|plan|output]` and
    `[keys.vim]` (leader and the keys after it), with warnings for unknown names,
    conflicts and keys that hide navigation or vim keys; the help, palette, status bar
    and messages show your keys.
  - Unicode in the editor: combining marks are drawn with their letter and invisible
    format characters (bidi controls, ZWJ, BOM, ...) as a dim `·`.
  - Formatter and autocomplete: keyword phrases (`WITH TIME ZONE`, `AT TIME ZONE`, `LOCK IN
    SHARE MODE`, `NULLS FIRST`, window frame bounds, `IS [NOT] DISTINCT FROM`) change case
    as a unit and names keep theirs; columns named like non-reserved keywords (`next`,
    `key`, `rows`, ...) still derive for completion.
  - `docs/ARCHITECTURE.md` sections on the mouse, the theme, the panel sizes, the
    `testing` feature and the release.
- Releases and installation:
  - A release workflow (`.github/workflows/release.yml`) builds static Linux binaries
    (x86_64 and aarch64, musl) and macOS binaries (Apple silicon and Intel), packaged as
    `databasetui-<target>.tar.gz` with a `SHA256SUMS` and signed build provenance
    attestations for version tags (`gh attestation verify --source-ref`). A version tag creates a draft release with the
    notes of its `CHANGELOG.md` section; pull requests that touch the release files run it
    as a dry run. The steps are in `docs/RELEASING.md`.
  - `install.sh`: `curl -fsSL …/releases/latest/download/install.sh | sh` installs the
    binary for the machine into `~/.local/bin` (`--to DIR`, `--version vX.Y.Z`), with
    `curl` over HTTPS only, after checking its SHA-256 and the archive's contents, and
    without `sudo`; a truncated download runs nothing. `scripts/test-install.sh`
    tests it against a fake release in CI on Linux and macOS, with shellcheck.
  - The Linux builds use the mimalloc allocator: musl's own allocator made formatting a
    10,000-line file about twice as slow.

### Changed

- The binary is now `databasetui` (was `dbtui`); it accepts `--version` and `--help`. The PostgreSQL
  `application_name` is `databasetui`. Release builds use thin LTO and are stripped, and no longer
  contain the fake test driver (`testing` feature).
- Startup draws the first screen without asking the terminal for the cursor position (a
  round trip, and a failure after 2 s on a terminal that never answered); the keyboard
  protocol check now runs after the first screen. Inactive file tabs and `snippets.toml`
  are read right after it. A startup benchmark over a heavy profile keeps the first frame
  under 200 ms.
- Dates and times use `jiff` instead of the unmaintained `chrono` (RUSTSEC-2026-0543).
- `F1`–`F4` / `Alt+1`–`Alt+4` show and focus a hidden panel, focus a visible one and hide
  it only when it already has focus.
- The help dialog also lists the Files, Databases and Output keys, and scrolls.
- The Output shows the date of entries from previous days.
- The minimum supported Rust version is declared (`rust-version = "1.94"`).
- Global shortcuts, help and status bar come from a single `Action` enum and binding
  table (`app::keys`); the help also lists the Result and Output keys.
- Quitting asks for confirmation only for unsaved file tabs; consoles are kept by the
  session.
- `ResultSet` keeps its rows and columns private, so the column-width cache cannot be
  bypassed.
- The Files and Databases keys moved from the panel widgets into the binding table
  (`Panel(Files)`, `Panel(Databases)` scopes), so the palette lists them too; the four
  panels move through one navigation layer (`app::nav`).
- `Esc` back to the editor is a standard-keymap binding only.
- The Output search is a shared panel input line (`ui::input_line::LineInput`): AltGr
  characters can be typed, leaving the panel ends the editing and keeps the text, and an
  Output emptied by its filter says that nothing matches.
- The buffer has undo groups; `Ctrl+Z` restores the selection that existed before the
  edit.
- The help groups related actions by their shared title instead of by the `Alt+` prefix
  of their keys.
- pt-BR delete titles read "Excluir", like the dialogs.
- `Enter` on an Output entry goes to the error of a failed statement; opening the SQL
  in a new console moved to `o` (`Enter` still does it on other entries).
- Cancelling is per statement: a cancel that arrives late never reaches the next
  statement, and the network drivers send one cancel per request instead of one every
  50 ms.
- Statement classification looks past `WITH`: a data-modifying CTE counts as a write
  (history, the first-page cut of non-last queries, production checks).
- The connection picker (`F6`) has a second step for the database.
- "Export all" connects through the same path as the tabs (password and timeout), shows
  `Connecting…` and can be cancelled with `Esc`.
- `db::open_session` takes a `ConnectContext` (secrets, tunnels, prompter, progress); the
  network drivers share `connect_error`, `end_tx`, the cancel closure and `meta_err`
  through `db::net`.
- A tab connecting through an SSH tunnel shows its progress (`SSH …` per hop, then the
  database) and `F9` abandons it; `Esc` keeps its editing meaning.
- A known_hosts line that names the host with a key databasetui cannot use (`ssh-dss`, FIDO) counts
  as a different key, so the host key is reported as changed.
- The connection form grows the SSH fields and the Result title shows a running state.
- Metadata: the cache has a generation per connection and database (a reply that arrives
  after a reload is dropped) and a load state per schema; the worker returns whole-schema
  columns, the search path and, for PostgreSQL, the parent of a partition.
  `ConnectContext` has `interactive`; a quiet connection only uses a tunnel that is
  already open (`Tunnels::lease_existing`).
- "Reload metadata" is a single palette action: from the editor it reloads the active
  tab's metadata without touching the tree, from the Databases panel (`R`) the selected
  node.
- `Ctrl+P` opens the palette with the list closed; with the list open it moves in it, and
  in vim's insert mode `Ctrl+N` / `Ctrl+P` open the list (as in vim), so the palette is
  `Esc` then `Ctrl+P` there. The help and the README say so.
- Fuzzy matching (`crate::fuzzy`) reuses buffers, reports match positions and counts
  camelCase humps as word starts, so the order of palette and tree-filter results can differ
  slightly in names with camelCase.
- Vim's `.` records `RecKey`s (a key or an edit the app made), so it repeats an accepted
  item or a filled-in snippet; the snippet session is one undo group.
- The SSH socket folder and the user id are found when the first tunnel needs them, not at
  startup, and `SshEnv`'s `Debug` no longer does any I/O.
- `scripts/it.sh` rebuilds the test images (`--build`); `ssh-inner` reuses the
  `ssh-bastion` image; `sha2` is bumped from the yanked 0.11.2.

### Fixed

- Rerunning while an `EXPLAIN` runs in an open PostgreSQL transaction no longer asks
  (cancelling an `EXPLAIN` keeps the transaction), and no cancel is sent while the
  savepoint of an `EXPLAIN` is being set up or undone; a read-only `ANALYZE` is titled
  `ANALYZE` (`ANALYZE undone` only for a statement that writes).
- The help marks the typing keys that work outside the editor only (`F12 / ?*`) and
  closes on your Help keys; formatting from a panel says which tab it formatted; a
  case-only rename works on case-insensitive file systems (macOS), and a failed way back
  names the temporary file.
- Lists scroll like a list: the first visible row stays put when you click or move inside
  the window and is clamped when the list shrinks.
- A statement with `;;` keeps the blank line before the next one.
- A multi-statement run no longer stalls behind a paged `SELECT` that is not its last
  statement: that query stops at its first page and the following statements run.
  Scrolling to its end never asks for more rows, and the editor tab keeps showing the
  run as busy (`▶`) until the following statements have run.
- A connection failure is recorded in the Output instead of being lost.
- The Result title reads `500+ rows` like the Output, keeps the `+` after `F9` stops a
  paged result, and no longer shows `0 ms` while the time is unknown.
- SQLite paths in the connection form expand a leading `~` and are made absolute.
- Saving a file deleted outside databasetui recreates it; saves keep the file's permissions
  and never write through a leftover temporary file.
- Metadata errors in the Databases tree are localized.
- A paged query recorded in the Output at its first page is updated with its final
  outcome (row count, error, or stop), and a write with `RETURNING` followed by other
  statements records its rows affected instead of the rows shown.
- Plain-letter shortcuts match case-sensitively (`f` is not `F`).
- The Output entry of a paged query discarded by a new run or by closing the tab is
  updated with the rows loaded so far.
- Pretty-printed JSON in the value viewer keeps the original text for copying.
- Export never re-runs a write (only read-only statements) and refuses a destination
  whose `.part` file is busy.
- Drafts are kept on exits that were not confirmed, orphan drafts are kept, and session
  warnings are not lost.
- The connection picker scrolls, the connection form keeps typed values when the store
  is read-only, a detached tab no longer keeps the file's title, CI no longer cancels
  runs on `main`, and workspace writes fsync the parent directory.
- Editor edges: `PageUp` on the first line goes to column 0, `PageDown` on the last line
  to its end, `Home` on a line of only spaces always goes to column 0, and `Tab` finds
  the next tab stop by display column (after a tab or a wide character).
- The find bar searches from the cursor left by a replace or an undo, and toggling an
  option keeps the current match when it still matches.
- `Y` in the grid without a result says there is nothing to copy instead of opening the
  dialog, and a new result drops the old selection anchor.
- The lexer handles PostgreSQL `E'…'` strings and nested `/* */` comments, and on MySQL
  `--` starts a comment only before a space or the end of the line; dollar-quote tags
  are scanned in linear time.
- SQLite: errors are no longer swallowed when an empty result is prepared again; hidden
  and generated columns appear in the metadata (`table_xinfo`); attached databases are
  listed as schemas; a closed result sink stops the statement instead of reporting it
  as cancelled; a committed `INSERT … RETURNING` cancelled during row delivery is
  reported as done.
- A panicking session worker no longer leaves the tab running: the Output records the
  error and the next run starts a new session.
- A panicking export task is reported as an error instead of as cancelled.
- M4 follow-ups: a statement that fails after an early break is no longer reported as done
  (SQLite `reset()`); runs replaced while a tab connects get a history entry; `F9` during a
  drain does not mark the queued run cancelled; a failed connect resets a pending database
  switch; the password dialog keeps its cursor visible and an export restart uses the
  result captured when it started; the database picker releases the home metadata worker
  and an old session keeps a file's database; a failed `connections.toml` write no longer
  forgets the password, and a late keyring write no longer survives a forget (a write that
  times out and lands after a later forget is still open); the Output keeps room for the SQL
  next to long errors.
- M6: SQLite foreign keys that name only the parent table (`REFERENCES t`) resolve to the
  parent's primary key instead of an empty column; stale metadata replies no longer
  overwrite a newer load; the warnings of a new SSH tunnel persist in the Output instead of
  only showing in the status bar; the SSH socket folder is no longer created for users
  who never use SSH; a warning entry in the Output never reopens as a console.

### Known limitations

- `Ctrl+Backspace` arrives as `Ctrl+H` in many terminals and opens Replace.
- "Export all" re-runs only read-only statements on a new connection.
- With the system clipboard in use, a very large copy is formatted synchronously.
- OSC 52 copies are capped at 1,000,000 base64 bytes (tmux needs `set -g
  set-clipboard on`).
- `trim_trailing_whitespace` also trims inside multi-line SQL string literals.
- A `.part` file left by a crash blocks exporting to that file until it is removed.
- Vim mode: global shortcuts take priority in insert mode (`Ctrl+W` closes the tab);
  visual block columns are chars; patterns use the `regex` crate syntax; no macros or
  named registers; the palette's keymap switch is not saved.
- The Databases filter only sees loaded nodes, and the grid search only loaded rows (a
  search over a very large result pauses and `n` / `N` continue it).
- No `DELIMITER` command; a MySQL/MariaDB `CALL` shows only its first result set, and
  MySQL shows `TX?` after a `CALL`.
- Manual-mode tabs show `TX?` and ask on close while a statement runs or holds a page.
- The production check is lexical: `PREPARE`, trigger, function and `DO` bodies are not
  inspected, nor `ALTER … DROP COLUMN` or an always-true `WHERE`.
- PostgreSQL sessions use `TimeZone = UTC`; MariaDB `JSON` shows as text; on MySQL and
  MariaDB an empty `SELECT`/`RETURNING` result and the sync query after `CALL`,
  `SET autocommit` or `USE` reset `SHOW WARNINGS`.
- Wiping passwords from memory and SQLite error positions are best effort.
- `EXPLAIN ANALYZE` on MySQL 8.0 does not run a single-table `INSERT`, `UPDATE` or `DELETE`
  (the server's own limit); a plan the converters cannot read shows its raw text.
- The formatter has no SQL parser: unsupported statements and `BEGIN … END` bodies stay as
  they were, and at very narrow widths a short call can break early.
- A tab that is connecting cannot be cancelled; it waits for the connect timeout.
- `COPY` to or from the client is not supported. SSH tunnels need Unix sockets (Linux and macOS).
- Autocomplete: `SET search_path` and `ATTACH` typed in a tab do not change the
  suggestions; on MySQL/MariaDB a `USE` does; a connection with a password or a tunnel loads its metadata by itself only
  after you connected to it once in this run; a quiet load may read the OS keyring at
  startup (a locked keyring can show the system's unlock prompt); the analyzer reads
  tokens and does not understand every dialect extension.
