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
- opens its tabs in manual mode (unless its Transactions field says `auto`);
- checks every run before sending it (`F5`, `Ctrl+Enter`, `<Space>r`, a selection) and,
  when a statement is destructive, lists the dangerous statements and why in a
  "Production connection" dialog: `Enter` runs the whole run, `Esc` cancels all of it.

Destructive means `DELETE` or `UPDATE` without a `WHERE` at their own level (a `WHERE`
inside a subquery does not count), also inside a CTE (`WITH x AS (DELETE …)`) or in
MySQL's multi-table form; `DROP` of anything; and `TRUNCATE`. `EXPLAIN ANALYZE` counts as
the statement it runs. Commit and rollback are never asked about.

## Errors and positions

When a statement fails and the database says where, the status bar shows
`Line L, column C: message`; the cursor stays where it was. In the Output, `Enter` on an
error entry goes to the error: it activates the tab and puts the cursor on the error when
the statement is still at the same place in the editor, finds it elsewhere in the text
when it moved, and otherwise says the statement is no longer in the editor. On other
entries `Enter` opens the SQL in a new console, and `o` does that on any entry.

PostgreSQL gives the exact character; MySQL and MariaDB give a line (`at line N`), so the
cursor goes to the start of that line of the statement; SQLite's position is best effort.
