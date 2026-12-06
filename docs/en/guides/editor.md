---
title: Editor
description: "The SQL editor: tabs, running statements, find and replace, command palette."
---

The editor holds your SQL files and consoles as tabs. This page covers tabs and consoles, find and replace, the command palette, how the session and drafts are saved, and where indentation settings come from.

![Editing SQL in tabs](../../media/editor.gif)

## Tabs and consoles

Each open file and each console is an editor tab. `Ctrl+T` opens a new console, `Ctrl+W` closes the tab (a tab with unsaved changes asks first), `Ctrl+PgDn` and `Ctrl+PgUp` switch tabs and `Ctrl+S` saves; on a console without a file `Ctrl+S` opens "Save as". Each tab has its own connection, chosen with `F6`; a file remembers the one you chose for it. All the keys are in [Shortcuts](../reference/shortcuts.md#global).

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

`Ctrl+P` opens a fuzzy-searchable list of every action; `Enter` runs it. Typing `exp`
finds "Export…", for example. While the [completion list](autocomplete-snippets.md) is
open `Ctrl+P` moves in it instead, and in vim insert mode it opens the list: press
`Esc` first to reach the palette. "Reload metadata" and "Reload snippets" are in the
palette too.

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
