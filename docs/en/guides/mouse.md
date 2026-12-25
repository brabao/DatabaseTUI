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
| Result grid | selects the cell; `Shift`+click extends; a column header selects the whole column (`Shift`+click: the columns up to it) | opens the cell's value | selects the range | scrolls; `Shift`+wheel or a horizontal wheel walks the columns |
| Output | selects the entry | `Enter` (goes to the error or reopens) | | scrolls |
| Plan | selects the node; on the marker it folds or unfolds | folds or unfolds | | scrolls (tree and raw text) |
| Dividers between panels | | back to the default size | resizes | |
| Dialogs with a list (palette, pickers, help) | chooses the item without confirming | confirms, as `Enter` | | scrolls the list |
| Outside an open dialog | ignored | ignored | ignored | ignored |

While a dialog is open only the dialog answers the mouse.

## Buttons

With `mouse = true` the panels also draw small icon buttons on their top borders and on the
right of the status bar; the bottom borders stay clean. A button does what its key does.
Rest the pointer on one for 300 ms and a tooltip shows its icon, its name, the key you have
set for it and a line on what it does; the tooltip goes away when the pointer leaves the
button, on a key, a click, a turn of the wheel, a resize or when a dialog opens. Tooltips
below a top border open downwards, those of the status bar upwards.

Turn the buttons off with `buttons = false` in `config.toml`, or for the session with
"Show/hide buttons" in the command palette; the icons in the trees and the tabs stay (they
follow `icons`, see [Settings](../reference/config.md)). When a border is too narrow the
less important buttons are left out first. A button that cannot act now is dim and does not
respond to clicks (its tooltip still shows, with the name dim); in an empty panel it is
left out. A button that is on, such as the Output filter or the AI's Free mode, is drawn
filled or bold. A double click on a button counts as one click.

The editor's `■` stops what runs on the tab, the AI's answer included (with the focus on
the editor, the cancel key, `F9`, leaves a running AI answer alone).

The icons below are those of `icons = "emoji"` and `"none"`; with `"nerd"` the buttons use
Nerd Font glyphs instead.

| Where | Buttons |
|---|---|
| Editor, header | the engine icon and `connection/database` open the connection picker (`F6`); the `TX` / `MANUAL` mark switches the transaction mode; without a connection, "Choose connection"; then `▶` Run, `■` Stop, `◇` Explain, `◆` Explain Analyze, `≡` Format, `✓` Commit, `↺` Rollback, `⌕` Find |
| Tabs bar | the `●` of an unsaved tab saves it; `×` on each tab closes it (same confirmations as `Ctrl+W`); `+` opens a new console |
| Find bar | `Aa` case, `W` whole word, `.*` regex, `↑` `↓` previous and next match, `×` close; on the replace line, Replace and Replace all |
| Files, top border | `+` new file, `+/` new folder, `✎` rename, `✗` delete, `⌕` filter |
| Databases, top border | `+` new connection, `❯` new console on the selected connection, `✎` edit, `✗` delete, `↻` reload, `⌕` filter |
| Result grid, top border | `◂` `▸` (result tabs), `¶` grid/text, `⧉` copy, `⎘` copy as, `⌕` search (`↑` `↓` while searching), `⊡` view value, `⬚` select all, `⤓` export |
| Plan, top border | `¶` tree/text, `⊡` details, `⇕` expand, `⧉` copy plan |
| Empty Result | `▶` Run |
| Output, top border | `▽` filter (`▼` while on; the tooltip says which), `⌕` search, `↯` go to error, `↗` open in console, `⊡` view SQL, `⧉` copy SQL |
| AI, top border | `➤` send, `■` stop, `✚` new conversation, `◐` mode, `✓` `↺` commit and rollback while the agent's transaction is open; on the selected call `⇕` expand, `⧉` copy SQL, `↗` open in console; `❖` model; `⚿` API key; when blocked, only the buttons that solve it (choose connection, or set key and choose another model) |
| Dock, right of the top border | `Result │ Output │ AI` switch the tab; when the dock is narrower than 70 columns only the active name shows, and a click on it goes to the next tab (also with `buttons = false`) |
| Status bar, right | `▤` Files, `⛁` Databases, `▦` Result, `▭` Output, `✦` AI show or hide a panel (a hidden one is shown and focused; shown ones are bright, hidden ones dim); `⤢` maximize; `≡` command palette; `?` help |
| Dialogs | the hint on the bottom border becomes text buttons with the same keys, such as `[Save]`; `×` in the top-right corner is `Esc` |
| Form fields | a click on a connection-form field focuses it; in Export and Copy as, `◀` / the value / `▶` step the format like `←` `→`, the scope value toggles, and `[x]` toggles the headers |

The clickable form fields work whenever the mouse is on, even with `buttons = false`.

## Status bar

The left of the status bar shows what matters now, in this order: the vim mode badge (with
`keymap = "vim"`), then the first of: a message (it goes away on the next key), what the
active tab is doing ("Running… 3 s", or the connection being opened), the summary of its
result (rows and time, or the error), or a short list of keys. While the agent has a
transaction open on the tab, "● transaction open (N changes)   F7 Commit   F8 Rollback"
follows. When it does not fit, the text is cut with `…`; the buttons on the right stay.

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
with `set -g mouse on`. The tooltips need the terminal to report every movement of the
pointer (mode 1003), which the app asks for only while the buttons are on; tmux and some
terminals do not pass these on, and there the tooltips do not show, while clicks work as
usual. To leave the mouse to the terminal altogether, set `mouse = false`
in `config.toml`.
