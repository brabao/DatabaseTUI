---
title: Production safety
description: Mark connections as production and see where errors happened.
---

Production connections get a red marker, start in manual mode (except on MongoDB) and ask before destructive statements run. This page also explains how failed statements report their line and column and how the Output takes you to them.

![Production safety guard asking for confirmation](../../media/production.gif)

## Production connections

Mark a connection as Production in its form and databasetui:

- shows a red `●` before its name in the tree;
- shows a red `●` before each of its tabs, with the file name in red, so a production tab
  stands out even when it is not the active one;
- shows the red `●` and `connection/database` in bold red in the editor's header while one
  of its tabs is active;
- opens its tabs in manual mode (unless its Transactions field says `auto`, or it is a
  MongoDB connection, which has no manual mode yet);
- checks every run before sending it (`F5`, `Ctrl+Enter`, `<Space>r`, a selection) and,
  when a statement is destructive, lists the dangerous statements and why in a
  "Production connection" dialog: `Enter` runs the whole run, `Esc` cancels all of it.

Destructive means `DELETE` or `UPDATE` without a `WHERE` at their own level (a `WHERE`
inside a subquery does not count), also inside a CTE (`WITH x AS (DELETE …)`) or in
MySQL's multi-table form; `DROP` of anything; and `TRUNCATE`. `EXPLAIN ANALYZE` counts as
the statement it runs. Commit and rollback are never asked about.

### MongoDB

Nobody can tell what a script will do before it runs, so on a MongoDB connection the
question comes in the middle: the script stops right before each destructive or
administrative operation (see [Safety](mongodb.md#safety)), and the dialog shows the
operation with its real values.

```js
for (const name of ["old_a", "old_b"]) db.getCollection(name).drop()
```

This asks twice, once per collection. Each operation is saved as soon as it runs, so the
answer to the second question changes nothing in the first.

- `y` (or "Run anyway") runs the operation. `Enter` does nothing here.
- `n`, `Esc` or a click outside the dialog declines: the operation does not run and the
  script ends there, even inside `try`/`catch`. What it did before stays.
- `F9` cancels the script.
- The dialog opens by itself, maybe while you type, so only `Esc` and `F9` count at once:
  the other answers need 400 ms without any key, and `y` also a second since the last `y`
  you typed anywhere.
- `↑` and `↓` scroll a long operation.

When the script is in another tab, the status bar says `an operation is waiting for your
confirmation`, and the dialog opens once you go to that tab. The wait does not count in the
statement's time.

Inserts, updates and deletes with a filter, `createIndex`, `$out` and `$merge` run without a
question, except in `admin`, `config`, `local` or a `system.*` collection, where every write
asks. In the command line and MCP nobody can answer, so what would ask here is refused there
(see [Writing to MongoDB](cli.md#writing-to-mongodb)).

## Errors and positions

When a statement fails and the database says where, the status bar shows
`Line L, column C: message`; the cursor stays where it was. In the Output, `Enter` on an
error entry goes to the error: it activates the tab and puts the cursor on the error when
the statement is still at the same place in the editor, finds it elsewhere in the text
when it moved, and otherwise says the statement is no longer in the editor. On other
entries `Enter` opens the SQL in a new console, and `o` does that on any entry.

PostgreSQL gives the exact character; MySQL and MariaDB give a line (`at line N`), so the
cursor goes to the start of that line of the statement; SQLite's position is best effort.
