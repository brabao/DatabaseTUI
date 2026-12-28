---
title: Results
description: Result tabs, copy and export.
---

Every statement that returns rows gets its own result tab. This page covers result tabs, selection totals, copying and exporting, the clipboard, and filtering the trees and searching the grid.

![Browsing query results](../../media/results.gif)

## Result tabs

Every statement that returns rows gets its own result tab, and so does a statement that
fails (it shows the error). A statement without rows keeps its tab (the summary) only if
it is the last one and no other tab remains. A new run replaces all result tabs of the
editor tab; result tabs are not saved in the session.

`t` in the Result panel (or the `¶` Text button on its top border) switches a result tab
between the grid and a text view: what the statement printed, then each loaded row as
indented JSON (MongoDB documents in relaxed Extended JSON). A statement that printed
something and then failed opens in text, at its end: what it printed, followed by its error.
Scrolling past the end loads more rows, as in the grid, and `y` copies the whole text; `t`
again goes back to the grid. A MongoDB statement that only prints, or whose value is the
reply of a write (`insertOne`, `updateMany`…), opens in text; the name `createIndex` returns
and the `true` of `drop` are in the grid. The grid's own actions (search, selection, Copy
as, View value, the vim visual modes) only say which key goes back to the grid, and showing
the text ends a visual mode.

## Selection totals

Select several cells (drag, `Shift`+click or `Shift` plus the arrows, `Ctrl+A`), or a
whole column by clicking its header (`Shift`+click on another header takes the columns in
between; `Ctrl+Space` does the same from the keyboard; with the vim keymap, also `v`,
`V` and `Ctrl+v`, see [Vim mode](vim-mode.md#panels)), and the status bar shows, after
the result's summary:

```
✓ 20 rows · 3 ms   Sum 210 · Avg 10.5 · Min 1 · Max 20 · Count 20
```

- Integers and `DECIMAL`/`NUMERIC` values add up exactly, so money keeps its cents; a
  floating-point value makes the sums floating-point. A sum too large to keep exactly is
  shown with `≈`.
- `NULL` is skipped, and so are text, dates and other values that are not numbers:
  `Count` is how many numbers were added up. With no number selected, only `Count`
  shows, counting the cells that are not `NULL`.
- The figures are written as the grid writes numbers: a dot before the decimals, no
  thousands separator. The average keeps up to four decimals more than the data.
- Only loaded rows count. When the selection reaches the last loaded row and the result
  has more rows in the database, the totals end with `partial: loaded rows only`;
  scrolling to the end loads the rest.

## Copy and export

- `y` / `Ctrl+C` copies the selection: a single cell copies its whole value (`NULL`
  becomes the text `NULL`); a range copies in the current copy format (TSV with a header
  by default). `Y` opens "Copy as…" to change the format and the header, and the choice
  applies to the next copies of the run.
- `Enter` on a cell opens a viewer with its whole value (`w` wraps lines, `y` copies).
  JSON values are shown re-indented, but a copy still gives the original text.
- `e` exports the result to a file. Formats: CSV, TSV, JSON, JSON Lines, Markdown,
  SQL INSERT, HTML and aligned text. In CSV and TSV a `NULL` is an empty field, in JSON
  and JSON Lines it is `null`, in SQL it is `NULL`, and in Markdown, HTML and aligned
  text it is the text `NULL`; bytes are written in full as hex (`0x…`).
- The default path is `~/{tab name without extension}.{extension}`; changing the format
  changes the extension until you edit the path. An existing file asks for confirmation.
  The file is written to a hidden `.{name}.part` next to it and renamed at the end;
  failure or cancellation removes it.
- When the result is not complete (more pages to load), "all rows" runs the tab's
  query again on a new connection and streams every row to the file. Being another
  connection, it does not see what the tab changed and has not committed yet (manual
  mode or an open transaction). It uses the
  connection that produced the result, even if the tab was switched to another one
  since; if that connection was deleted, the export fails with an error. It connects
  with the same password and timeout as the tab: while it connects the dialog shows
  `Connecting…` and `Esc` cancels. `F9` cancels a running query; with nothing running it
  cancels the export in progress.

![Exporting results](../../media/export.gif)

### Clipboard

Copying always fills databasetui's internal clipboard and sends an OSC 52
sequence to the terminal (so it works over SSH). With a local desktop (macOS outside SSH;
Linux with `DISPLAY` or `WAYLAND_DISPLAY` outside SSH) it also fills the system
clipboard. Set `clipboard = "auto"` (default), `"osc52"` or `"system"` in `config.toml`.
OSC 52 is limited to 1,000,000 bytes of base64; a larger copy is not sent to the
terminal and a warning appears. In tmux, enable it with `set -g set-clipboard on`.

## Filtering the trees and searching the grid

These work with both keymaps.

- `/` in Files filters the whole workspace (up to 10,000 entries; past that a warning
  says the filter is limited) and in Databases the nodes already loaded. Names match when
  they contain the text, ignoring case and accents; the folders above a match stay
  visible. The panel title shows `/{text}`. `Enter` stops typing and keeps the filter
  (`Enter` again opens or expands the selection), `Esc` clears it; the selected entry
  stays selected (in Files, with its folders expanded).
- `/` in the Result grid searches the loaded cells the same way; `Enter` goes to the
  first match from the cursor, `n` / `N` to the next / previous one (wrapping, with a
  message) and the matching cells on screen are highlighted. `Esc` clears the search.
- With the standard keymap, the first `Esc` clears an applied filter or search and the
  next one goes back to the editor; with vim, `Esc` never leaves the panel.
