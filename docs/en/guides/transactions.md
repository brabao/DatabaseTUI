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
transaction open asks to commit or roll it back first. MongoDB tabs always run in autocommit
for now: `F7`, `F8` and this command have nothing to do there (the command line and MCP do
run a MongoDB script in a transaction, see [Writing to MongoDB](cli.md#writing-to-mongodb)).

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

## Closing with a transaction open

Closing the tab, `:q`, choosing another connection or
database for it, editing or deleting its connection, switching its mode and quitting ask
first when its transaction is open (`TX`, `TX!` or `TX?`): `C` commits, `R` rolls back,
`Esc` cancels. Quitting asks once per tab, in tab order. The action goes on only after the
commit or rollback succeeds (10 seconds at most); a failed commit keeps the tab open and
shows the error. `:q!` rolls back without asking (it is vim's "discard"). Closing the
terminal does not ask: the connection drops and the server rolls the transaction back.
