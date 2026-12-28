---
title: EXPLAIN
description: Query plans as a tree.
---

`Ctrl+E` shows the plan of a statement without running it, and `Alt+E` runs it with `EXPLAIN ANALYZE`, always rolled back (on MongoDB, both only read). This page covers what each database runs, the rollback guarantee and the Plan tab.

![Reading an EXPLAIN plan](../../media/explain.gif)

`Ctrl+E` (`<Space>e` in vim) shows the plan of the statement under the cursor, or of the
selected statements, without running it. `Alt+E` (`<Space>E`) runs it with `EXPLAIN
ANALYZE`, so the plan also shows the real rows, loops and times. Both are also in the
command palette. A statement that already starts with `EXPLAIN` (or `DESCRIBE`, or
`ANALYZE` on MariaDB) is not explained again: the status bar says to run it with `F5`.

An explain is a run like any other: it replaces the result tabs of the editor tab (one
**Plan** tab per statement), `F9` cancels it, a tab without a connection asks for one, and
each statement is an entry in the Output (its result reads `plan`). A database error
points into your statement, not into the `EXPLAIN …` text databasetui sent.

| Database | Estimated plan | `Alt+E` |
|---|---|---|
| PostgreSQL 13+ | `EXPLAIN (FORMAT JSON)` | `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)` |
| MySQL 8.0.18+ | `EXPLAIN FORMAT=TREE` | `EXPLAIN ANALYZE` |
| MySQL 8.0.16–8.0.17 | `EXPLAIN FORMAT=TREE` | the estimated plan, with a note |
| MySQL before 8.0.16 | `EXPLAIN FORMAT=JSON`: the raw text only | the same, with a note |
| MariaDB 10.6+ | `EXPLAIN FORMAT=JSON` | `ANALYZE FORMAT=JSON` |
| SQLite | `EXPLAIN QUERY PLAN` | the estimated plan, with a note (SQLite does not measure) |
| MongoDB 6.0+ | `explain` with `queryPlanner` | `explain` with `executionStats` (see [MongoDB](#mongodb)) |

## `EXPLAIN ANALYZE` always rolls back

It really runs the statement, so databasetui wraps it in
a transaction (or, when the tab has a transaction open, in a savepoint) that it undoes on
every outcome: success, error and `F9`. That holds for a plain `SELECT` too, because a
`SELECT` can call functions that write. Before an `Alt+E` on anything that is not a read-only
`SELECT`, a dialog says the statement will really run and be undone; on a production
connection it is the production dialog. A plain `Ctrl+E` never asks, because it runs
nothing. The exception is **MySQL and MariaDB non-transactional tables (MyISAM, MEMORY)**:
writes to them cannot be rolled back, and the dialog says so. Open transactions are left
as they were; only the savepoint `dbtui_explain` comes and goes. MongoDB needs none of this:
there, an explain only reads.

**The Plan tab** shows the operations as a tree with the object, cost, rows (estimated, and
real with `Alt+E`), loops, time and each node's share. The title tells `estimated`,
`ANALYZE` (a query: nothing was written) or `ANALYZE undone` (a statement that writes) and,
when the database reports them, planning and execution times. The most expensive node (by
its own time with ANALYZE, otherwise by its own cost) is highlighted, and a row count that
is off by 10× or more is marked. On narrow panels the loops, object and cost columns go
first. The keys are in the Plan table of [Shortcuts](../reference/shortcuts.md#plan-panel-focused-on-a-result-tab-that-shows-a-plan): `Enter`, `←`/`→` fold the tree, `v` shows every
attribute of a node (filter and index conditions included), `r` switches to the raw text the
database returned (indented JSON, the TREE text, or SQLite's tree; scroll it, sideways too,
with the navigation keys and `←`/`→` or `h`/`l`) and `y` copies it. The raw text has no
search: copy it with `y` to look into it elsewhere. If databasetui cannot read a plan (a new
server version), the tab shows the raw text with a note.

## MongoDB

End the statement with a `find` or an `aggregate`, or write a [`SELECT`](mongodb-sql.md), and
press the same keys: `Ctrl+E` shows the plan the server chose, and `Alt+E` runs the query to
measure the documents, the index keys and the time of each stage.

```js
db.orders.find({status: "paid"}).sort({at: -1})
```

- **The tree** has one node per stage of the plan (`IXSCAN`, `FETCH`, `COLLSCAN`, …) and one
  per stage of an `aggregate`. On a sharded cluster, each shard has its part. `v` shows the
  details of a node, and `r` the document the server sent.
- **It only reads.** Neither key ever asks, on production too, and both work in a read-only
  session. A statement that writes is stopped at the write: `Explain runs only reads:
  db.orders.updateMany was not run.` To see the plan of an `updateMany` or a `deleteMany`,
  explain a `find` with the same filter.
- **The statement runs up to the cursor.** Its loops and the reads that come before run as
  usual; what it prints is not shown. A cursor that something already read, with `toArray()`
  for example, has no plan: `Explain needs a statement that ends with a find or an aggregate,
  not yet read.`
- **It runs outside the open transaction**, and leaves it as it was. The plan then says
  `The plan does not see what the open transaction wrote.`

To work with the plan in a script, use `cursor.explain()`, which returns it as a document. It
takes `"queryPlanner"` (the default), `"executionStats"` or `"allPlansExecution"`, and works on
the command line and MCP too:

```js
db.orders.find({status: "paid"}).explain("executionStats").executionStats.totalDocsExamined
```

Do not put it after an `aggregate` with `$out` or `$merge`: that pipeline runs and writes as
soon as `aggregate` is called, and `explain` then only gives an error that says so.
