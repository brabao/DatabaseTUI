---
title: Mouse
description: What the mouse does in the panels and the editor.
---

Clicks, double clicks, drags and the wheel work in the panels, the tabs, the dividers, the dialogs and the editor. This page lists them by place, for both keymaps, and says how to leave text selection to the terminal.

![Using the mouse](../../media/mouse.gif)

## In the panels, tabs and dialogs

With `mouse = true` (the default) the mouse works in the panels, the tabs, the dividers
and the dialogs. A click is a press and a release on the same spot; a double click is
two presses within 400 ms on the same cell; the wheel moves 3 lines.

| Where | Click | Double click | Drag | Wheel |
|---|---|---|---|---|
| Any panel | focuses it and acts as below | | | scrolls the panel under the pointer, without changing the focus |
| Editor tabs | activates (middle button closes, with the usual confirmations) | | | switches tab |
| `‹` / `›` on the tabs bar | activates the neighbouring hidden tab | | | |
| `Result` / `Output` titles and the result tabs | switches the tab | | | |
| Files / Databases | selects; on the `▸` / `▾` it opens or closes | `Enter` (opens the file, expands) | | scrolls |
| Result grid | selects the cell; `Shift`+click extends | opens the cell's value | selects the range | scrolls; `Shift`+wheel or a horizontal wheel walks the columns |
| Output | selects the entry | `Enter` (goes to the error or reopens) | | scrolls |
| Plan | selects the node; on the marker it folds or unfolds | folds or unfolds | | scrolls (tree and raw text) |
| Dividers between panels | | back to the default size | resizes | |
| Dialogs with a list (palette, pickers, help) | chooses the item without confirming | confirms, as `Enter` | | scrolls the list |
| Outside an open dialog | ignored | ignored | ignored | ignored |

While a dialog is open only the dialog answers the mouse.

## Buttons

With `mouse = true` the panels also draw small buttons on their borders and in the status
bar. A button is a click on a label such as `[Run F5]`; it does what its key does, and the
label shows the key you have set for it. Turn them off with `buttons = false` in
`config.toml`, or for the session with "Show/hide buttons" in the command palette. When the
panel is too narrow, the less important buttons (such as Save, Find and Replace on the
editor) are left out first, so the others keep their labels and keys; then the labels
shrink in steps: label only, icon only; and only then are the other buttons left out. A
button that cannot act now is dim and does not respond to clicks; in an empty panel it is
left out. A double click on a button counts as one click. In the status bar a message
comes first: while one is shown the buttons there shrink to their icons if it needs the
room.

The editor's `[■ Stop]` stops what runs on the tab, the AI's answer included (with the
focus on the editor, the cancel key, `F9`, leaves a running AI answer alone).

| Where | Buttons |
|---|---|
| Editor, bottom border | Run, Stop, Explain, Explain Analyze, Format, Commit, Rollback, Save, Find, Replace |
| Editor, header | `[connection/database]` opens the connection picker; the `TX` / `MANUAL` mark switches the transaction mode; without a connection, `[Choose connection]` |
| Tabs bar | `×` on each tab closes it (same confirmations as `Ctrl+W`); `+` opens a new console |
| Find bar | `[↑]` `[↓]`, `[Aa]` `[W]` `[.*]`, Replace, Replace all, `×` |
| Files, bottom border | `+` new file, `+/` new folder, `✎` rename, `✗` delete, `⌕` filter |
| Databases, bottom border | `+` new connection, `✎` edit, `✗` delete, `↻` reload, `⌕` filter |
| Result grid, bottom border | `◂` `▸` (result tabs), Copy, Copy as, Export, View value, Select all, Search, `↑` `↓` while searching |
| Plan, bottom border | Tree/Text, Details, Expand, Copy plan |
| Empty Result | `[▶ Run]` |
| Output, bottom border | Filter, Search, Go to error, Open in console, View SQL, Copy SQL |
| AI, bottom border | Send, Stop, New conversation, mode, Commit and Rollback while the agent's transaction is open, API key; on the selected call: Expand, Copy SQL, Open in console; when blocked: Choose connection or Set key |
| Status bar | `[Files]` `[Databases]` `[Result]` `[Output]` `[AI]` show or hide a panel (a hidden one is shown and focused); `[Max]`; `[≡ Commands]`, `[? Help]` |
| Dialogs | the hint on the bottom border becomes buttons with the same keys; `×` in the top-right corner is `Esc` |
| Form fields | a click on a connection-form field focuses it; in Export and Copy as, `◀` / the value / `▶` step the format like `←` `→`, the scope value toggles, and `[x]` toggles the headers |

The clickable form fields work whenever the mouse is on, even with `buttons = false`.

## Mouse in the editor

The mouse never changes the text: it moves the cursor and selects. Clicking closes the
completion list; while a snippet is being filled in, a click outside its current
placeholder ends it (a click inside it does not), and so does a turn of the wheel that
moves the cursor out of it. Over the completion list itself, a click selects an item, a
double click accepts it (as `Enter`) and the wheel moves the selection; the text under the
list is never touched.

With the standard keymap:

| Action | Effect |
|---|---|
| Click | puts the cursor on the character under the pointer (or at the end of the line) and drops the selection |
| `Shift`+click | extends the selection to there |
| Drag | selects from where the button was pressed to the pointer; above or below the text the view scrolls one line per movement |
| Double click | selects the word (the same words as `Ctrl+←` / `Ctrl+→`) |
| Triple click | selects the whole line |
| Wheel | scrolls the view; the cursor only moves when it would leave the screen |

With the vim keymap the mouse works as in vim with `mouse=a`:

| Action | Effect |
|---|---|
| Click in normal mode | moves the cursor, never past the last character of the line |
| Click in insert mode | moves the cursor and stays in insert mode |
| Click in visual mode | leaves visual mode and moves the cursor |
| `Shift`+click | extends the selection to there: in visual mode the cursor end moves; otherwise a charwise visual selection starts at the cursor (from insert mode the insert ends as with `Esc`) |
| Drag | charwise visual selection from where the button was pressed (from any mode; from insert mode the insert ends as with `Esc`) |
| Double click | selects the word in visual mode (`viw`) |
| Triple click | selects the line (`V`) |
| Wheel | scrolls as with the standard keymap, without changing the mode |

A click is a motion: it is never repeated by `.` nor undone by `u`, and it cancels a pending
count or operator (`3d`) as `Esc` does. In insert mode it ends the text typed so far, as the
arrow keys do in vim: `.` repeats what was typed after the last click, and `u` undoes the
two parts one at a time. A turn of the wheel that moves the cursor in insert mode does the
same. `gv` selects again the last selection made with the mouse.

## Selecting text with the terminal

The app asks the terminal for clicks and for movements with a button held, so the terminal
no longer selects text by itself. To select text with the terminal anyway, hold `Shift`
while dragging (`Option` in most macOS terminals). Inside tmux, mouse events only arrive
with `set -g mouse on`. To leave the mouse to the terminal altogether, set `mouse = false`
in `config.toml`.
