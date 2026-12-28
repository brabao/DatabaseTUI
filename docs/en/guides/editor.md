---
title: Editor
description: "The SQL editor: tabs, running statements, query parameters, find and replace, command palette."
---

The editor holds your SQL files and consoles as tabs. This page covers tabs and consoles, query parameters, how each run is marked beside the line numbers, find and replace, the command palette, how the session and drafts are saved, and where indentation settings come from.

![Editing SQL in tabs](../../media/editor.gif)

## Tabs and consoles

Each open file and each console is an editor tab. `Ctrl+T` opens a new console, `Ctrl+W` closes the tab (a tab with unsaved changes asks first), `Ctrl+PgDn` and `Ctrl+PgUp` switch tabs and `Ctrl+S` saves; on a console without a file `Ctrl+S` opens "Save as". Each tab has its own connection, chosen with `F6`; a file remembers the one you chose for it. All the keys are in [Shortcuts](../reference/shortcuts.md#global).

## Query parameters

Code copied into the editor often carries placeholders: `${userId}` from a TypeScript template
string, `:id` from TypeORM or Knex, `$1` from node-postgres, `?` from mysql2, `#{id}` from
MyBatis. The editor colors them, and running a statement that holds any (`F5`, and the
EXPLAIN keys) first opens the **Parameters** dialog, with one field per parameter. `Enter` runs
with the values in place; the text in the editor stays as you pasted it.

```sql
select * from orders where status = ${status} order by ${column}
```

A value goes into the query exactly as typed: type `'paid'` with its quotes for a string,
`created_at` for a column, `1, 2, 3` for a list. A parameter that appears more than once, in
one statement or in several of the selection, is asked once; each bare `?` is a field of its
own (`? #1`, `? #2`). The dialog offers the values typed last (kept only while the app runs).
`Tab`, `Shift+Tab`, `↑` and `↓` move between the fields, `Ctrl+U` clears one, `Esc` runs
nothing.

| Format | Where | Not a parameter |
|---|---|---|
| `${expr}` | anywhere, also inside quotes (`'%${q}%'`) | in comments and in dollar-quoted bodies |
| `#{name}` | every engine but MySQL and MariaDB | MySQL and MariaDB, where `#` starts a comment |
| `:name`, `:...name` | every engine | right after a name, a digit, `)`, `]`, a quote or `:` (`x::int`, `a[1:2]`), or before `=` (`:=`) |
| `$1`, `$2` | every engine | inside strings and function bodies |
| `?`, `?1` | every engine but PostgreSQL | PostgreSQL, where `?` is a JSON operator |

`[parameters]` in `config.toml` chooses the formats, for every engine or per engine (see
[Configuration](../reference/config.md#parameters)). The history records the statement that
ran, with the values in it, so Output's "go to error" cannot find it in the editor; the
status bar's line and column of an error point at the text as written.

## Running part of a statement

With the cursor inside a subquery or a CTE body, `F5` (and the EXPLAIN keys) asks what to
run: the innermost part around the cursor, each one that encloses it and,
last, the whole statement. The editor highlights the part in focus; `↑`/`↓` (or `k`/`j`)
choose, `Enter` runs and `Esc` runs nothing. With a selection, or with the cursor outside
any subquery or CTE, nothing changes: the selection or the statement runs.

```sql
with active as (select id from customers where active),
     orders as (select * from orders where customer_id in (select id from active))
select count(*) from orders
```

With the cursor on `select id from active`, the list offers that subquery, the body of
`orders` and the whole statement. A part is a `( … )` that starts with `SELECT`, `WITH` or
`VALUES`, or a CTE body (with the cursor also on its name); `IN (1, 2)` and function calls
do not count. The cursor is inside from on the `(` to on the `)`; right after the `)` is
outside, and so is on the statement's last `)`, so a query typed up to its last `)` runs
whole (in vim mode too).

The part runs exactly as written. A CTE that uses another one, as `orders` above, or a
subquery that uses columns of the outer query, fails on the database: the app neither
completes nor rewrites the text. Parameters inside the part are asked as usual, and the
production and ANALYZE confirmations apply to the part. `[execution]` in `config.toml`
picks the behavior (see [Configuration](../reference/config.md#execution)): `"ask"` asks,
`"smallest"` always runs the innermost part and `"largest"` always runs the whole
statement, which turns the feature off.

## Run marks beside the line numbers

After a run, each statement that ran gets a mark beside its line number: `✓` when it worked,
`✗` when the database returned an error, `⊘` when it was cancelled, and a spinner while it is
still running. A selection with several statements marks each one, so an `UPDATE` or `DELETE`
that returns no rows still shows how it went without opening the Output. When two statements
start on the same line, the line shows the worse of the two.

The marks show the last run of the tab only: a new run replaces them. They stay while you move
the cursor, select or scroll, and go away as soon as the text changes (typing, deleting,
pasting, undo). They are not saved with the tab.

## Find and replace

`Ctrl+F` opens the find bar at the bottom of the editor (a single-line selection becomes
the query); `Ctrl+H` also shows the replacement. `Enter`/`↓` next match, `↑` previous,
`Tab` switches to the replacement (`Enter` there replaces the current match), `Alt+A`
replaces all (one undo step), `Alt+C` / `Alt+W` / `Alt+R` toggle case, whole word and
regex (with regex on, `$1` and `${name}` in the replacement expand to groups), `Esc`
closes it. While the bar is open, `Ctrl+C` / `Ctrl+X` / `Ctrl+V` copy, cut and paste the
active field and `Delete` does nothing, so they never edit the SQL behind the bar. At most
10,000 matches are highlighted.

![Find and replace in the editor](../../media/find-replace.gif)

## Command palette

`Ctrl+P` opens a fuzzy-searchable list of the actions; `Enter` runs the one chosen. Some depend
on the connection of the tab: "Show generated JavaScript" is only there on
[MongoDB](mongodb-sql.md#see-the-javascript-of-a-select). Typing `exp` finds "Export…", for
example. While the [completion list](autocomplete-snippets.md) is open `Ctrl+P` moves in it
instead, and in vim insert mode it opens the list: press `Esc` first to reach the palette.
"Reload metadata" and "Reload snippets" are in the palette too.

![Using the command palette](../../media/palette.gif)

## Session and drafts

databasetui saves `session.toml` every 5 seconds when something changed and on quit: open
tabs (files by their path in the workspace, consoles with their text), each tab's
connection, cursors, the active tab and which panels are visible. Reopening restores
them; a file that disappeared is dropped with a warning. Because consoles are saved
with the session, quitting only asks for confirmation when a file tab has unsaved
changes. A corrupt `session.toml` is renamed to `session.toml.bak` and databasetui starts with
an empty console and a warning.

![Restoring the session and drafts](../../media/session.gif)

Every 5 seconds each unsaved tab whose text changed is also written to
`drafts/<tab key>.sql`. Saving or closing the tab deletes its draft, and so does a normal
quit. After a crash, a draft replaces the text of the restored tab with the same key
(one undo step, the tab stays unsaved); a draft with no tab opens as a console. A status
message tells you when this happens.

Only one databasetui saves the session and drafts of a data folder at a time (it locks
`instance.lock` there). Another databasetui started over the same folder warns that its session
and drafts will not be saved: it opens with an empty console, never touches the first
one's files, and asks before quitting with unsaved consoles.

A file remembers the connection you chose for it (`file-connections.toml`, keyed by its
path in the workspace); renaming or deleting it in Files updates that index.

## Indentation and .editorconfig

For files in the workspace, the `.editorconfig` files inside the workspace folder apply; consoles and files without rules use `[editor]` of `config.toml`. Saving applies the settings as a single undo step. The keys are listed in [`.editorconfig`](../reference/config.md#editorconfig) and [`[editor]`](../reference/config.md#editor).
