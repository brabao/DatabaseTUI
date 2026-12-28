---
title: Known limitations
description: Things databasetui does not do.
---

Things databasetui does not do, or does differently from what you might expect, grouped by area.

## Editor

- The editor moves the cursor per character, not per grapheme: a letter with a combining
  accent takes two presses of an arrow key (the cursor sits on the letter's cell for the
  accent), and emoji sequences joined with ZWJ are drawn as separate emoji. Invisible
  direction and formatting characters (such as `U+202E` or `U+200B`, and the blank Hangul fillers) are drawn as a dim
  `·`; the text itself is never changed and copying keeps the real characters.
- `trim_trailing_whitespace` from `.editorconfig` also trims inside multi-line SQL string
  literals.

## SQL and execution

- Statements are split on `;` and blank lines without a full SQL parser, so a
  `CREATE TRIGGER ... BEGIN ...; END` body (or any statement containing `;` or a blank
  line) is split into broken pieces. The `DELIMITER` command of the `mysql` client is not
  SQL and does not exist here: a script that uses it fails with the server's message.
- A tab in manual mode shows `TX?`, and asks before closing, while a statement is still
  running or holds a page of rows, even when no transaction is open yet.
- The production check reads the statement's tokens; it does not look inside code that
  runs later or from text: `PREPARE` / `EXECUTE`, the bodies of triggers, functions and
  procedures (or the `CALL` that runs them) and PostgreSQL `DO` blocks. `ALTER … DROP
  COLUMN` and a `WHERE` that is always true are not detected either.
- Passwords are wiped from memory on a best-effort basis: the database driver keeps its
  own copies while a connection exists.
- SQLite's error position is best effort; some errors come without one.
- `COPY … FROM STDIN` / `TO STDOUT` is not supported (use a file on the server or
  `\copy` in `psql`), and neither is MySQL's `LOAD DATA LOCAL`.
- SSH tunnels are not available on Windows, and a warning from `~/.ssh/config` only
  shows in the form and in Test connection (see [SSH tunnels](../guides/ssh-tunnels.md)).
- When a selection runs several statements, a `SELECT` that is not the last one stops
  after its first page of 500 rows (recorded as `500+ rows`) so the statements after
  it are not held up; run it on its own to page through all of its rows. Writes with
  `RETURNING` always run to completion.
- A `${...}` or `#{...}` parameter is recognized only when it closes on its own line, and
  a `:name` right after a name with no space (`a[lo:hi]`) is not one. Output's "go to
  error" does not find a statement that ran with parameters (see
  [Query parameters](../guides/editor.md#query-parameters)).
- Running part of a statement offers only parts in parentheses: a `UNION` branch or the
  `SELECT` of an `INSERT … SELECT` is not offered. The part runs as written, without the
  CTEs it depends on (see
  [Running part of a statement](../guides/editor.md#running-part-of-a-statement)).

## PostgreSQL

- PostgreSQL sessions run with `TimeZone = UTC` (the driver library sets it), so
  `timestamptz` values show with `+00` and `now()::date` is the UTC date.

## MySQL and MariaDB

- A `CALL` shows only the first result set of the procedure (a message
  says how many more it returned), and on MySQL the tab shows `TX?` after a `CALL`
  because the procedure may have committed or opened a transaction (MariaDB reports it).
- MariaDB `JSON` columns show as text (the server sends them as `LONGTEXT`).
- An empty result of a `SELECT` or `RETURNING`, and the query databasetui
  runs after `CALL`, `SET … autocommit` and `USE` to follow the transaction state, reset
  `SHOW WARNINGS`, which then no longer describes your statement.

## MongoDB

- The fields of a collection, in the Databases tree, in autocomplete and for the AI agent,
  come from a sample of its documents (100 by default, `sample_size` under
  [`[mongodb]`](config.md#mongodb)), so a field that few documents have may not show, and
  the sample changes each time the collection loads.
- Field paths go at most 3 names deep (`a.b.c`), and only the first 100 elements of each
  array are looked at. A field whose name holds a dot (`"a.b"`) shows with the same name as
  the field `b` inside the document `a`, in the tree and in the collection's description.
- Autocomplete does not suggest the stages that only Atlas (`$search`, `$vectorSearch`…) or a
  sharded cluster (`$shardedDataDistribution`) has, and there are no snippets,
  not even in a `SELECT`.
- Of SQL, only `SELECT` runs, without `WITH`, `UNION`, subqueries, window functions or
  `RIGHT JOIN`, and some answers are not the ones of a SQL database. What it takes and what is
  different are in [SQL on MongoDB](../guides/mongodb-sql.md).
- In a `SELECT`, the type of a column whose first value comes after the first 100 documents is
  `null` in the JSON of the command line and MCP. The values are right.
- A collection that its first insert creates is not suggested until the metadata reloads
  (`R` in the Databases panel, or "Reload metadata").
- Transactions need a replica set or a sharded cluster: on a standalone server the tab stays
  in autocommit. The server ends one about 60 seconds after it opens, and an operation that
  fails in it loses all of it, since there are no savepoints. Changes to the structure,
  `$out`, `$merge`, administrative commands and writes to capped or time-series collections
  run outside and first commit what the transaction holds (see
  [Transactions](../guides/transactions.md#mongodb)).
- While a page of results waits to be read, databasetui does not look whether the server ended
  the transaction: you hear of it with the next statement, page or commit.
- To notice that the server ended the transaction, databasetui reads one document of the
  collection last written. A database user that may write to it but not read it loses the
  transaction at that moment.
- Explain takes only a `SELECT`, or a `find` or an `aggregate` that the statement ends with, and
  never sees what the open transaction wrote.
- A cancelled or failed script leaves what it had already written outside a transaction. The
  message counts the write operations that completed; of an `updateMany`, a `deleteMany`, an
  `$out` or a `$merge` that failed it only says that some documents may have changed.
- `insertOne` and `insertMany` do not put the `_id` they generate in the script's own object:
  take it from the reply (`insertedId`, `insertedIds`).
- The arguments of one call may add up to 16 MB, so a large `insertMany` or `bulkWrite` must
  be split.
- A `bulkWrite` with `{ordered: false}` reports only its first error, and in a transaction
  it stops there.
- A loop with an empty body and a `;` (`while (next());`) is a syntax error unless it is
  inside a block or a function, because the `;` ends the statement: write `while (next()) {}`.
- A script sent from the command line or MCP returns only its last statement's result;
  what an earlier statement found is not shown (print it to see it in the `log`).
- `describe` (and MCP's `describe_table`) takes a collection name with a dot whole: `a.b`
  is the collection `a.b`, never `b` in a database `a`. Give the database with `-d` (in
  MCP, `schema` or `database`).
- The `system.*` collections are not listed in the tree, `show collections`, `tables` or
  `list_tables`, and `describe` does not describe them.
- The `log` of an MCP reply stops at 16 KB (its first lines, then a line saying it was
  cut); the command line keeps up to 1 MB.
- The AI agent works only in Read-only mode on a standalone server, since it has no
  transaction for you to commit (see [AI agent](../guides/ai-agent.md#mongodb)).
- Format SQL leaves a MongoDB script as it is, and a `SELECT` in it too.

## Autocomplete

- `SET search_path` and `ATTACH` typed in a tab do not change the
  suggestions (PostgreSQL and SQLite use the connection's own search path as loaded); on
  MySQL and MariaDB a `USE` does.
- A connection that needs a password or an SSH tunnel loads its metadata
  by itself only after you connected to it once in this run (or the password is in the
  keyring and the tunnel is open); before that, `Ctrl+Space` asks for it.
- The analyzer reads tokens, not a full SQL grammar, so unusual syntax
  (vendor extensions, long procedural bodies) can get no suggestions or the wrong ones;
  it never blocks typing. On a table with partitions only the parent is suggested.
- The language of the built-in snippet descriptions is fixed when databasetui
  starts.

## AI agent

- Read-only mode is enforced by the database (a read-only transaction on PostgreSQL, MySQL
  and MariaDB; a read-only open of the file on SQLite), on top of a statement check. A
  read-only transaction protects data and schema, but it does not stop administrative
  functions that write nothing to a table (such as `pg_terminate_backend`) or extensions
  that open another connection (such as `dblink`). For a full guarantee use a connection
  whose database user only has `SELECT`. MongoDB has no read-only session: there databasetui
  itself refuses what is not a read, and the full guarantee is a user with the `read` role.
- The agent has its own database session: it does not see what your tab has not committed,
  and your tab does not see the agent's pending changes. That session keeps `sql_mode`
  without `ANSI_QUOTES` and `NO_BACKSLASH_ESCAPES` (MySQL, MariaDB) or
  `standard_conforming_strings` on (PostgreSQL), and the agent cannot change them, the
  client character set or `autocommit`.
- Free mode keeps the agent's writes in a transaction, but a MySQL or MariaDB statement that
  commits by itself (DDL) makes everything pending final once you approve it, and cannot
  be rolled back.
- A Free-mode transaction left idle for 10 minutes is rolled back by the server on
  PostgreSQL and MariaDB. MySQL has no such setting: there, pending changes hold their row
  locks until you commit or roll back. On MongoDB the server ends the transaction about 60
  seconds after it opens, idle or not, and any statement of the agent that fails undoes what
  you had not committed.
- The Anthropic, OpenAI and xAI APIs, OpenRouter and Ollama are supported (not Google's API
  directly, nor LM Studio and other local servers); there is no masking of columns, and the rows the
  agent reads are sent to the provider (with a local model, a program on your machine). Conversations are not saved between runs, and the
  mode always starts in Read-only. See the [AI agent guide](../guides/ai-agent.md).

## Formatter and plans

- MySQL has no tree for a single-table `UPDATE` or `DELETE` (8.0 and 8.4) nor for an
  `INSERT … VALUES` (8.0): `EXPLAIN FORMAT=TREE` and `EXPLAIN ANALYZE` answer
  `<not executable by iterator executor>` without running it. databasetui then asks for
  `EXPLAIN FORMAT=JSON` and shows that estimate as raw text, with a note (`Alt+E` adds that
  the database does not measure it). MariaDB runs them under `ANALYZE` (undone).
- The MySQL TREE plan is read from text, so an operation databasetui does not know is still a
  node but without its object; the raw text always has everything. MySQL real row counts
  are averages per loop and can show fractions.
- Plans: SQLite has no `ANALYZE`, and MySQL before 8.0.16 has no tree (the raw JSON only);
  the Plan tab says so. A Plan tab is not saved in the session, like any result tab.
- The formatter has no SQL parser: it works on statements it recognizes by their first
  keywords and on a shallow structure, and a statement it does not know stays untouched.
  A `CREATE TRIGGER`/`PROCEDURE` with a `BEGIN … END` body stays as it is (a blank line
  between the header and `BEGIN` still splits it). At narrow widths (`max_line_length` of
  40) a short call can break because of the text that follows it, and a window frame line
  (`ROWS BETWEEN … AND …`) never breaks.
- `Ctrl+Alt+L` is taken by the screen lock on KDE, Xfce and Cinnamon; use `Alt+Shift+F`
  there.

## Vim

- Global shortcuts win over vim in every mode, so in insert mode `Ctrl+W`
  closes the tab instead of deleting a word (and `Ctrl+H` opens replace).
- Visual block columns are chars, not screen columns, so with tabs or wide
  characters a block can look ragged.
- Search and `:s` patterns use the `regex` crate syntax (plus `\<`, `\>`, `\c`
  and `\C`), not vim's own regex dialect (`\v`, `\(…\)`, `\{n}` and the like).
- No macros, named registers, marks other than `'<` / `'>`, `>` / `<`,
  `gu` / `gU`, replace mode, `Ctrl+a` / `Ctrl+x`, `H M L` or `zz`.
- Switching the keymap from the command palette lasts until you quit; set `keymap` in
  `config.toml` to keep it.

## Terminal and clipboard

- Many terminals send `Ctrl+Backspace` as `Ctrl+H` (byte `0x08`), so it opens find and
  replace instead of deleting a word.
- At startup databasetui asks the terminal one question: whether it supports the kitty
  keyboard protocol. It asks after drawing the first screen, so the screen never waits for
  it, but keys typed before the answer arrives are handled only once it does: over SSH
  that is one network round trip, and with a terminal that never answers, up to 2 seconds
  (the protocol then counts as unsupported). Nothing else at startup waits for the
  terminal.
- With the system clipboard in use, a very large copy is formatted on the UI thread and
  can pause the interface for a moment.
- A copy above the OSC 52 limit (1,000,000 base64 bytes) is not sent to the terminal;
  see the [clipboard notes](../guides/results.md#clipboard).

## Export

- "All rows" export re-runs only read-only statements (a `SELECT`, or a `WITH` without
  `INSERT`/`UPDATE`/`DELETE`/`REPLACE`/`MERGE`) on a new connection; for anything else
  only the loaded rows can be exported.
- A `.part` file left behind by a crash blocks exporting to that destination until you
  remove it.
- The pretty-printed JSON in the value viewer is for reading; copying gives the original
  text.

## Filters and search

- The Databases filter only sees the nodes already loaded (expand a connection or schema
  first).
- The grid search only sees the loaded rows (scroll to the end, e.g. with `G` or
  `Ctrl+End`, to load the rest); on a very large result it pauses after 250,000 cells and
  `n` / `N` go on from there.
