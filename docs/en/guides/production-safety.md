---
title: Production safety
description: Mark connections as production and see where errors happened.
---

Production connections get a red marker, start in manual mode and ask before destructive statements run. This page also explains how failed statements report their line and column and how the Output takes you to them.

![Production safety guard asking for confirmation](../../media/production.gif)

## Production connections

Mark a connection as Production in its form and databasetui:

- shows a red `●` before its name in the tree;
- shows a red `●` before each of its tabs, with the file name in red, so a production tab
  stands out even when it is not the active one;
- shows the red `●` and `connection/database` in bold red in the editor's header while one
  of its tabs is active;
- opens its tabs in manual mode (unless its Transactions field says `auto`, or it is a
  standalone MongoDB server, which has no transactions);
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
administrative operation (see [Safety](mongodb.md#safety)), and before any operation that
would save what waits in your transaction. The dialog shows the operation with its real
values.

```js
for (const name of ["old_a", "old_b"]) db.getCollection(name).drop()
```

This asks twice, once per collection. A `drop` cannot be undone, so the answer to the second
question changes nothing in the first.

- `y` (or "Run anyway") runs the operation. `Enter` does nothing here.
- `n`, `Esc` or a click outside the dialog declines: the operation does not run and the
  script ends there, even inside `try`/`catch`. In autocommit, what it did before stays. In
  manual mode, a transaction with the work of earlier statements stays open for you to commit
  or roll back; one that this same statement opened is undone.
- `F9` cancels the script.
- The dialog opens by itself, maybe while you type, so only `Esc` and `F9` count at once:
  the other answers need 400 ms without any key, and `y` also a second since the last `y`
  you typed anywhere.
- `↑` and `↓` scroll a long operation. One of more than 4,000 characters is cut, and the
  dialog says `Only part of this operation is shown.` Of a `bulkWrite` it says how many
  operations of each kind there are and shows the destructive ones in full. The others would
  run without a question, so they are only counted, except the first insert, whose long texts
  are cut. (All but the inserts show when the whole `bulkWrite` runs outside the transaction
  in manual mode, and every one when it is administrative.)

More lines may come in the dialog:

- `This runs outside the transaction and cannot be rolled back.` In manual mode, for an
  operation that does not fit in a transaction.
- `It also saves what you wrote before it.` The transaction holds earlier writes, which a `y`
  commits: `F8` can no longer undo them. After a `n` they are still there for `F7` or `F8`.
- `Standalone MongoDB server: no transactions, writes are saved at once.` What you allow
  cannot be rolled back.
- `Capped collection: new documents remove the oldest ones.` The operation writes to a
  collection with a size limit, so what it inserts may push older documents out.

When the script is in another tab, the status bar says `an operation is waiting for your
confirmation`, and the dialog opens once you go to that tab. The wait does not count in the
statement's time.

In manual mode, updates and deletes wait in the transaction like any other write, also after a
`y`, and the dialog has none of those two lines. A `drop` and the other operations that do not
fit in one run outside, and first commit what the transaction holds (see
[Transactions](transactions.md#mongodb)). As what waits in the transaction is never saved without
your yes, each of them asks when there is something to commit, also a `createIndex`, a `$out`,
a `$merge` or an insert into a capped collection.

With nothing to commit, inserts, updates and deletes with a filter, `createIndex`, `$out` and
`$merge` run without a question, except in `admin`, `config`, `local` or a `system.*`
collection, where every write asks. In the command line and MCP nobody can answer, so what would ask here is refused there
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
