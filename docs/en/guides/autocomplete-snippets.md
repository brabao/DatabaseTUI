---
title: Autocomplete and snippets
description: Autocomplete suggestions and snippets.
---

The suggestion list opens by itself while you type and follows subqueries, CTEs and aliases. This page covers what it suggests, how to open and close it, snippets (built-in and your own), how the metadata is loaded and the settings.

![Autocomplete suggestions while typing](../../media/autocomplete.gif)

The suggestion list appears by itself while you type, below the cursor, and works the
same way with the standard and the vim keymap (in insert mode). Each row shows a letter
for its kind (`k` keyword, `f` function, `s` schema, `t` table, `v` view, `c` column,
`a` alias, `j` JOIN clause, `+` snippet), the name with the matching letters
highlighted and, on the right, its detail (a column's type and table, a table's
schema, a function's arguments). The footer shows the position (`1/3`) and, when
there is something to say, the state of the metadata (`loading…`,
`metadata: Ctrl+Space to connect`, `metadata: error`). At most 10 rows show at a time
and 200 are kept.

## What it suggests

The analyzer reads the statement around the cursor token by
token, so it follows subqueries, CTEs and aliases, and it keeps working while the
statement is incomplete:

- after `FROM`, `JOIN`, `UPDATE`, `INSERT INTO` and the like: schemas and tables
  (views included; partitions of a partitioned PostgreSQL table are left out);
- after `JOIN`: first the whole clause built from the foreign keys between the
  tables already in the query (`customers c ON c.id = o.customer_id`), then tables;
- after `alias.` or `table.`: that table's columns, with their types;
- after `schema.`: that schema's tables (it loads when you type the dot);
- in `SELECT`, `WHERE`, `ON`, `GROUP BY` and the like: the columns of the tables in
  the query, aliases, functions and keywords;
- at the start of a statement: snippets and keywords.

The order is: foreign-key `JOIN` clauses, aliases and columns of the tables in the
query, tables on the search path, snippets, functions, keywords and, last, columns of
other tables. Those columns only show from 2 typed characters (1 after
`Ctrl+Space`) and match at the start of a word. Matching is fuzzy, ignores case and
accents and counts camelCase humps as word starts. A column that exists in several
tables of the query is inserted as `alias.column`. A name that needs quoting (mixed
case, a space, a reserved word) is quoted for the dialect (`"…"` on PostgreSQL and
SQLite, backticks on MySQL and MariaDB), and typing `"Ped` completes `"Pedido"`.
`keyword_case` (below) decides the case of keywords.

### MongoDB

On a MongoDB connection the list follows the shell: after `db.`, the collections of the
tab's database and the database methods; after a collection, its methods; after `find(...)`,
`aggregate(...)` and the cursor methods that chain (`sort`, `limit`, ...), the cursor's
methods; after `use `, the databases; at the start of a statement, `db`, `use`, `show` and the
shell's functions (`ObjectId`, `ISODate`, `print`, ...). A collection whose name is not a plain
JavaScript name (`order-items`, or one named like a method, such as `stats`) is written as
`db.getCollection("order-items")`. MongoDB has no snippets yet, not even in a `SELECT`.

In a [`SELECT`](mongodb-sql.md) the list is the one of SQL, with what is translated there: the
words, the functions, the collections and their fields. It suggests no `JOIN … ON` clause, since
a collection has no foreign keys.

Inside the arguments the list has the collection's fields, with their types, and the `$`
operators that fit where the cursor is: in filters, updates, pipeline stages, accumulators
and expressions.

```js
db.orders.find({status: "paid", "customer.city": {$in: ["Recife", "Natal"]}})
db.orders.aggregate([{$match: {status: "paid"}}, {$group: {_id: "$customer.id", n: {$sum: 1}}}])
```

- A letter, `$` or a quote opens the list; `{` and `,` do not, and `Ctrl+Space` always does. A
  name with a dot, such as `customer.city`, goes in with its quotes.
- After a stage that builds new documents (`$group`, `$count`, `$replaceRoot`…), only the
  fields named from that stage on are suggested.
- The fields come from a sample of the collection's documents (`sample_size` under
  [`[mongodb]`](../reference/config.md#mongodb)), so a field that few documents have may be
  missing. Each collection is sampled the first time its fields are needed, and the Databases
  tree uses the same sample. Operators show even when the fields cannot be read.
- After a `createCollection`, a `drop` or another change to the structure, or after a reload
  (`R` in the Databases panel, or "Reload metadata"), the fields are read again when next
  needed.
- If the sample fails, the footer says `metadata: error` and the Output has the reason. `Ctrl+Space`
  tries again. Typing does so only when the connection was lost and is back.
- Stages that only Atlas (`$search`, `$vectorSearch`…) or a sharded cluster
  (`$shardedDataDistribution`) has are not suggested. Typed by hand, they run on a server that
  has them.

## Opening and closing

The list opens by itself 60 ms after the last key when there
is something to offer, or once the schema you typed loads (`auto_open_delay_ms`;
`auto_open = false` turns it off). Pasting, undoing and moving the cursor never open it.
`Ctrl+Space` (`Ctrl+@` is the same key in many terminals) opens it right away, and
shows `no suggestions` for a moment when nothing fits (while the metadata still loads it
stays, with `loading…`). The keys are in the table under
[Completion](../reference/shortcuts.md#completion-editor-both-keymaps-with-vim-in-insert-mode). `Enter` or `Ctrl+Y` replace what you typed
of the name; `Tab` also replaces the rest of the word under the cursor. `Esc` or
`Ctrl+E` only close the list (with vim you stay in insert mode; the next `Esc` leaves
it). Typing a character that is not part of a name closes the list and types it. With
the vim keymap, accepting an item is part of the insert: `.` repeats the text that was
inserted and `u` undoes the whole insert.

## Snippets

A snippet is an abbreviation that expands into SQL with fields to fill
in. Pick one from the list (`Tab` or `Enter`), or type its prefix and press `Tab` with
the list closed. That works only where snippets are
offered, at the start of a statement and at keyword positions, never inside a column
or table name, where `Tab` keeps indenting. After the expansion the first field is
selected: type to replace it, `Tab` goes to the next field, `Shift+Tab` to the
previous one, and the last `Tab` (or `Esc`) ends the session with the cursor at `$0`.
A field that appears twice (`$1` used in two places) is a mirror: it copies what you
type in the first one. With the vim keymap, `u` and `.` treat the whole snippet and
what was typed in it as one edit. The built-in snippets:

![Expanding a snippet](../../media/snippets.gif)

| Prefix | Expands to |
|---|---|
| `sel` | `SELECT * FROM table` |
| `selw` | `SELECT … FROM table WHERE condition` |
| `selc` | `SELECT count(*) FROM table` |
| `cnt` | `SELECT count(*) FROM table WHERE condition` |
| `ins` | `INSERT INTO table (columns) VALUES (values)` |
| `upd` | `UPDATE table SET column = value WHERE condition` |
| `del` | `DELETE FROM table WHERE condition` |
| `cte` | `WITH name AS (…) SELECT … FROM name` |
| `join` | `JOIN table t ON t.id = other` |
| `ljoin` | `LEFT JOIN table t ON t.id = other` |
| `grp` | `SELECT column, count(*) FROM table GROUP BY column` |
| `ord` | `ORDER BY column DESC` |
| `case` | `CASE WHEN … THEN … ELSE … END` |

### Your own snippets

Your own snippets go in `snippets.toml` in the configuration folder, next to
`config.toml` (`~/.config/databasetui/snippets.toml`):

```toml
[[snippet]]
prefix = "selw"                  # what you type before Tab
description = "SELECT … WHERE"   # optional, shown in the list
body = """
SELECT ${2:*}
FROM ${1:table}
WHERE $0;"""
dialects = ["postgres", "mysql"] # optional: postgres, mysql, sqlite (mariadb uses mysql)
```

In a body, `$N`, `${N}` and `${N:default}` are fields (the default may hold other
fields), `$0` is where the cursor ends (the end of the snippet when absent), `\$`,
`\}` and `\\` are escapes, and a tab in the body becomes the tab's indentation. In a
TOML `"""` string a backslash has to be doubled (`\\$`; a `'''` string keeps it as it
is). Lines after the first keep the indentation of the line where the snippet
expands. A snippet with the
same prefix as a built-in replaces it, only for the dialects it lists (all of them
without `dialects`). The file is read when databasetui starts and by "Reload snippets" in
the command palette. A syntax or TOML error ignores the whole file, keeps the
built-ins and writes a warning with the line to the Output (`f` shows it under "all"
entries). Descriptions of the built-ins are translated when databasetui starts; the language
cannot change while it runs.

## Metadata

The suggestions come from the same cache as the Databases panel,
loaded in the background on a connection of its own, so typing never waits for the
network. Rules worth knowing:

- Loading for completion never asks you anything. It uses an SSH tunnel only if one is
  already open, and when a connection needs a password that is not in the keyring (or
  not typed yet) the list footer says `metadata: Ctrl+Space to connect`. Reading the
  keyring at startup is part of a quiet load, so a locked keyring may show your
  system's unlock prompt.
- `Ctrl+Space` and "Reload metadata" in the command palette are explicit: they may ask
  for the password, the passphrase or the host key, and a connection failure is
  written once to the Output as a warning.
- "Reload metadata" is one palette action. From the editor it reloads the active tab's
  metadata without touching the tree; from the Databases panel (`R` too) it reloads
  the selected node.
- After a DDL statement succeeds the metadata reloads by itself: right away on MySQL,
  MariaDB and MongoDB (DDL is saved at once there) and, in manual transaction mode, after
  the Commit, including a typed `COMMIT` or `END`.
- On PostgreSQL and SQLite the schemas searched are the server's `search_path` (SQLite:
  `main` and the attached databases). On MySQL, MariaDB and MongoDB it is the tab's database
  (the tab's `[connection/database]` label), or the connection's default database before the
  tab picks or uses one; with neither, the databases are suggested (on MongoDB, the database
  is `test`, as in mongosh).
- A connection that was only used for completion is closed when no open tab uses it.

## Configuration

In `config.toml`:

```toml
[completion]
auto_open = true            # open by itself while typing
auto_open_delay_ms = 60     # 0 to 1000
keyword_case = "preserve"   # "preserve" (as typed), "upper" or "lower"
```
