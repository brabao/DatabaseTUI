---
title: Transactions
description: Autocommit and manual transaction modes, commit, rollback and closing with a transaction open.
---

Each tab runs in autocommit or manual mode. This page explains how to switch modes, commit and roll back, read the transaction state in the tab label, and what happens when you close a tab with a transaction open.

![Running statements inside a transaction](../../media/transactions.gif)

Each tab runs in **autocommit** (the default) or **manual** mode. The connection's
Transactions field sets the starting mode (`default` is manual on production connections
and autocommit otherwise), and "Toggle autocommit/manual" in the command palette
(`Ctrl+P`; it has no shortcut) switches the current tab. Going back to autocommit with a
transaction open asks to commit or roll it back first. MongoDB tabs have the same two modes
and keys, with rules of their own: see [MongoDB](#mongodb).

- In manual mode a transaction opens by itself: PostgreSQL and SQLite get a `BEGIN`
  before the first statement of a run when none is open, and MySQL and MariaDB run with
  `SET autocommit = 0`. Your own `BEGIN`, `COMMIT`, `ROLLBACK` and savepoints work in both
  modes, and `SET autocommit = …` on MySQL or MariaDB switches the tab's mode.
- On SQLite in rollback-journal mode (not WAL), the `BEGIN` of manual mode before a
  `SELECT` keeps a read lock on the file until you commit or roll back, and other
  processes cannot write to the database meanwhile. Production connections start in
  manual mode: end the transaction with `F7` or `F8` after reading, or use autocommit.
- `F7` commits and `F8` rolls back the tab's transaction (both are in the palette too).
- On PostgreSQL, statements that cannot run inside a transaction (`VACUUM`,
  `CREATE INDEX CONCURRENTLY`, `CREATE DATABASE`, `ALTER SYSTEM` and the like) run on
  their own in manual mode when no transaction is open. With one open, databasetui refuses them
  before sending them, so a predictable error never aborts your work.
- The tab label and the editor border show the state: `TX` (a transaction is open), `TX!`
  (it failed: on PostgreSQL an error inside a transaction leaves it accepting only a
  rollback, and `F7` then rolls back and says so), `TX?` (unknown, e.g. after a `CALL` on
  MySQL, whose procedure may commit) and `MANUAL` (manual mode, no transaction open).
- SQLite reports its real state. For network databases databasetui follows the statements it
  runs, and on MySQL and MariaDB it asks the server after `CALL`, `SET … autocommit` and
  `USE`.

## MongoDB

On a replica set or a sharded cluster (as Atlas clusters are), a MongoDB tab in manual mode
keeps what you write in a transaction until you press `F7` to commit or `F8` to roll back.
A production connection starts that way, as on the other databases.

- **When it opens.** The first write opens the transaction, and the status bar says so:
  `Transaction open for about 60 s: F7 commits, F8 rolls back.` A read before it opens
  nothing; the reads after it are in the transaction and see what it wrote.
- **It does not wait for long.** The server ends a transaction about 60 seconds after it
  opens, whatever you do in it, unless its administrator chose another limit. databasetui
  notices by itself a little later and says `The server ended the transaction (60 s by
  default): nothing in it was saved.` For another tab, its name comes first. The status bar
  loses that at the next key, so the [Output](output-history.md) gets it as a line too: the
  statements that wrote in that transaction still show there without an error.
- **When something fails.** There are no savepoints. If the statement that opened the
  transaction fails or you cancel it, databasetui undoes the transaction by itself. If the
  transaction already held the work of earlier statements, the label turns to `TX!` and none
  of it can be saved any more: press `F8` (`F7` rolls back too, and says why). It happens
  when any operation in the transaction fails, a read or an error that the script catches
  included, and when you cancel a statement that wrote in it. An error of the script itself
  (a `throw`, a wrong argument), an operation you declined and one that failed outside the
  transaction leave it open, with what the statement had written in it, but only when an
  earlier statement had opened it: one that this same statement opened is undone, as above.
- **What does not fit in it.** Changes to the structure (`createIndex`, `createIndexes`,
  `dropIndex`, `dropIndexes`, `createCollection`, `createView`, `drop`, `dropDatabase`,
  `renameCollection`), `$out`, `$merge`, administrative commands, writes to capped or
  time-series collections and writes to `admin`, `config`, `local` or a `system.*` collection
  run outside. **They first commit what the transaction holds**, and `F8` can no longer undo
  that. On a production connection databasetui asks before it does so, whatever the operation
  is (see [Production safety](production-safety.md#mongodb)). When there was something to
  commit, the Output gets a line: `db.orders.createIndex saved what was written before it: it
  cannot run in a transaction.`
- **Reads that stay outside.** `estimatedDocumentCount`, `getIndexes`, `stats`,
  `runCommand`, `db.aggregate`, stages such as `$unionWith` or `$collStats`, and `distinct`
  on a sharded cluster may not see what the transaction wrote. A read in the transaction
  takes no `readConcern`.
- **Cursors.** One you keep in a variable ends with the transaction it was read in: read it
  whole first, with `toArray()`.
- **A commit without an answer.** If the server does not confirm, databasetui says that what
  was in the transaction may have been saved: check the data before you run it again. If it
  says that the commit was not sent, the transaction is still open: press `F7` again, or
  `F8`.

A standalone server has no transactions: the tab stays in autocommit, and each operation is
saved at once. databasetui says so when a tab that should be in manual mode connects, and when
you ask for that mode: `Standalone MongoDB server: no transactions, writes are saved at
once.` On a production connection the editor's header then shows `AUTO`. Before the first
connection it still shows `MANUAL`, because the kind of server is not known yet.

The command line and MCP run a whole script in one transaction: see
[Writing to MongoDB](cli.md#writing-to-mongodb).

## Closing with a transaction open

Closing the tab, `:q`, choosing another connection or database for it, editing or deleting
its connection, switching its mode and quitting ask first when its transaction is open
(`TX`, `TX!` or `TX?`): `C` commits, `R` rolls back, `Esc` cancels. Quitting asks once per
tab, in tab order. The action goes on only after the commit or rollback succeeds (10 seconds
at most); a failed commit keeps the tab open and shows the error, and so does a MongoDB
transaction that the server ended in the meantime. If a MongoDB script that is still running
saves the transaction before your answer takes effect, the tab stays open too, and the status
bar says which operation did it. `:q!` rolls back without asking (it is
vim's "discard"). Closing the terminal does not ask: the connection drops and the server
rolls the transaction back (MongoDB, at the latest when its time limit passes).
