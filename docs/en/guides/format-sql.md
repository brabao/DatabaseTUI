---
title: Format SQL
description: Lay out SQL without changing what it means.
---

`Ctrl+Alt+L` or `Alt+Shift+F` formats the file or the selected lines, changing only whitespace and keyword case. This page covers the keys, the layout, what is and is not formatted, and the settings.

![Formatting SQL](../../media/format.gif)

## Keys and scope

`Ctrl+Alt+L` formats the whole file, or the lines a selection touches (a selection is
extended to whole lines). `Alt+Shift+F` does the same: `Ctrl+Alt+L` is the screen-lock
shortcut of several Linux desktops (KDE, Xfce, Cinnamon), which swallow it before the
terminal sees it. It is also in the command palette. With vim, `<Space>f` formats the file
or the visual selection and `=` is an operator (`=ip`, `==`, `=G`, visual `=`; see [Vim mode](vim-mode.md)).
The whole format is one undo step and the cursor stays on the same token. Lines whose first
one starts inside a string, quoted name, comment or `$$` body are not formatted (the status
bar says so): read from there, the inside of that literal would be taken for SQL. A range
that ends inside one keeps it whole. Asked from a panel (the keys are global), the status
bar names the tab that was formatted: `formatted: console-1`.

A tab on a [MongoDB](mongodb.md) connection is left as it is, a `SELECT` in it too, and the
status bar says so.

## Layout

The layout is compact: each clause (`SELECT`, `FROM`, `JOIN`, `WHERE`, `GROUP BY`, …) starts
a line, its content stays on that line when it fits in `max_line_length`, and otherwise a
list breaks one item per line and a condition before each `AND` / `OR`. Subqueries,
function calls, `CASE` and `VALUES` follow the same rule:

```sql
SELECT o.id, c.name, sum(i.total) AS total
FROM orders o
JOIN customers c ON c.id = o.customer_id
WHERE o.status = 'paid' AND o.created_at > now() - interval '7 days'
GROUP BY o.id, c.name
ORDER BY total DESC;
```

## What it changes and what it leaves

The formatter changes only whitespace and the case of keywords; every result is checked
against the input (the same tokens, in the same order) and a statement that does not pass
stays as it was. Names (tables, aliases, columns, functions, types) keep their case where
they are names: in MySQL, table names and aliases can be case-sensitive (on Linux), so the
formatter never changes a name's case. A table or alias named like a keyword keeps it too
(`FROM t1, nulls first`), and so does a column named like one in a column list, a bare
`SELECT` or `ORDER BY` item and a `SET` target (`SELECT key, next`,
`CREATE TABLE t (key int)`); elsewhere a column name that is also a keyword
(`WHERE key = 1`) may be recased, which does not change its meaning (unquoted column names
ignore case in every supported database). Some keywords are phrases whose words the lexer
partly reads as names (`WITH TIME ZONE`, `AT TIME ZONE`, `LOCK IN SHARE MODE`,
`CURRENT ROW`, `NULLS FIRST`, `TRUE`): their words change case together, and the same words
outside such a phrase (`SELECT time, mode`) are names and keep their case. It formats
`SELECT`, `WITH`, `VALUES`, `TABLE`, `INSERT`, `REPLACE`, `UPDATE`, `DELETE`, `CREATE VIEW`,
`CREATE TABLE` and `CREATE INDEX`; any other statement (`ALTER`, `CREATE FUNCTION`, a
`CREATE TRIGGER … BEGIN … END` body, `DO`, `SET`, `GRANT`, …) is left exactly as it was, and
the status bar counts them (`formatted; 2 unsupported statements were left as they were`).

## Settings

Settings, in `config.toml` (see [Configuration](../reference/config.md#format)): `keyword_case` (`upper`,
the default, `lower` or `preserve`), `lines_between_statements` (0 to 2, default 1) and
`max_line_length` (40 to 1000, default 120). In a workspace file, `.editorconfig` wins:
`indent_style`, `indent_size` and `tab_width` set the indentation (tabs count as
`tab_width` columns, wide characters as two) and `max_line_length` the width (`off` means
no limit: clauses still take their own lines but lists never break). Consoles use `[editor]`
and `[format]` of `config.toml`.
