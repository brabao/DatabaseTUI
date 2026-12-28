---
title: Keyboard shortcuts
description: Every default key, by panel, with the vim and completion keys.
---

The tables below list what the help dialog (`F12`) shows; a test checks that they match
the binding table in `src/app/keys.rs`. In the dialog, a typing key that works only outside
the editor (such as the `?` of `F12 / ?`) is marked with `*`. These are the defaults: any of them can be changed
in `config.toml` (see [Remapping keys](../customization/remapping-keys.md)).

## Global

| Key | Action |
|---|---|
| `F5 / Ctrl+Enter` | Run statement |
| `Ctrl+E` | Explain |
| `Alt+E` | Explain analyze |
| `Ctrl+Alt+L / Alt+Shift+F` | Format SQL |
| `F9` | Cancel run |
| `F7` | Commit |
| `F8` | Rollback |
| `F6` | Choose connection |
| `Ctrl+T` | New console |
| `Ctrl+W` | Close tab |
| `Ctrl+PgDn` | Next tab |
| `Ctrl+PgUp` | Previous tab |
| `Ctrl+S` | Save |
| `Ctrl+Q` | Quit |
| `Ctrl+P` | Command palette |
| `Ctrl+F` | Find |
| `Ctrl+H` | Replace |
| `F12 / ?` | Help (`?` only outside the editor) |
| `F1 / Alt+1` | Files: show, focus, hide |
| `F2 / Alt+2` | Databases: show, focus, hide |
| `F3 / Alt+3` | Result: show, focus, hide |
| `F4 / Alt+4` | Output: show, focus, hide |
| `Alt+5` | AI: show, focus, hide |
| `F11 / Alt+M` | Editor fullscreen |
| `Tab / Shift+Tab` | Cycle focus (outside editor) |
| `Alt+← / Alt+→ / Alt+↑ / Alt+↓` | Move focus |
| `Alt+Shift+←` | Move divider left |
| `Alt+Shift+→` | Move divider right |
| `Alt+Shift+↑` | Move divider up |
| `Alt+Shift+↓` | Move divider down |
| `Esc` | Back to editor (outside the editor; standard keymap only) |

`F1`–`F4` (or `Alt+1`–`Alt+5`) show and focus a hidden panel, focus a visible one, and
hide the panel when it already has focus. Result, Output and AI share the bottom dock.

**Resizing.** `Alt+Shift+←→↑↓` move the nearest divider (2 columns or 1 row per press):
`←`/`→` move the left column's border; `↑`/`↓` move the border between Files and Databases
when one of them has focus, and the border above the bottom dock when the editor or the
bottom dock has. The sizes are percentages of the terminal, are kept in the session, and
stop at the minimums (the left column from 16 columns, leaving 40 for the editor; Files and
Databases 3 rows each). "Reset panel sizes" in the command palette restores the defaults
(22% / 40% / 40%). When the tabs bar is full, `‹` and `›` mark the tabs hidden on each side.

`Ctrl+Alt+L` locks the screen on several Linux desktops (KDE, Xfce, Cinnamon), which is why
`Alt+Shift+F` formats too. Formatting works on the selected lines, or on the whole file, and
changes only whitespace and keyword case, as a single undo step (see [Configuration](config.md)).

## Files (panel focused)

| Key | Action |
|---|---|
| `Enter` | Open file / expand folder |
| `a` | New file |
| `A` | New folder |
| `r` | Rename (a change of case only, `a.sql` to `A.sql`, works on case-insensitive file systems too) |
| `d` | Delete file (folders too) |
| `/` | Filter the tree |

## Databases (panel focused)

| Key | Action |
|---|---|
| `Enter` | Expand / collapse node |
| `a` | New connection |
| `e` | Edit connection |
| `d` | Delete connection |
| `n` | New console on this connection |
| `R` | Reload metadata |
| `/` | Filter the tree |

## Result (panel focused)

| Key | Action |
|---|---|
| `[` | Previous result |
| `]` | Next result |
| `Enter` | View value |
| `y / Ctrl+C` | Copy selection |
| `Y` | Copy as… |
| `e` | Export… |
| `Ctrl+A` | Select all |
| `Ctrl+Space` | Select whole column |
| `/` | Search the grid |
| `n` | Next match |
| `N` | Previous match |
| `t` | Result: grid or text |

`Shift` plus a movement key extends the selection to a range; `Ctrl+A` selects
everything loaded so far, and `Ctrl+Space` the whole columns of the selection. With
several cells selected, the status bar shows their sum, average, minimum, maximum and
count (see [Results](../guides/results.md#selection-totals)).

`t` shows the result as text: what the statement printed, then each loaded row as indented
JSON (MongoDB documents in relaxed Extended JSON). The movement keys scroll it (`Home`/`End`
and `←`/`→` sideways), scrolling past the end loads more rows like the grid does, and `y`
copies the whole text; `t` again goes back to the grid. A statement that only prints, or
fails after printing something, opens in text.

With the vim keymap the grid also has visual modes, shown on the status bar:

| Key | Action |
|---|---|
| `v / V / Ctrl+v` | Select cells / whole rows / whole columns |
| `o` | Go to the other corner of the selection |
| `Esc` | Leave visual mode |

In a visual mode every movement key extends the selection (counts too), a search jump
(`n` / `N`) extends it as well, and `y` copies it and goes back to normal mode. Pressing
the same key again leaves the mode, another visual key switches to it. Leaving the panel
keeps the mode and its selection for when you come back.

## Plan (panel focused, on a result tab that shows a plan)

| Key | Action |
|---|---|
| `[` | Previous result |
| `]` | Next result |
| `Enter` | Expand / collapse plan node |
| `←` / `h` | Collapse plan node / parent (raw: scroll left) |
| `→` / `l` | Expand plan node (raw: scroll right) |
| `v` | Plan node details |
| `r` | Plan: tree / raw text |
| `y` | Copy plan text |

The tree, the raw text and the node list move with the navigation keys below (`↑` `↓`,
`PgUp` `PgDn`, `Home` `End`, and with vim `j` `k` `gg` `G`).

## Output (panel focused)

| Key | Action |
|---|---|
| `Enter` | Go to the error (on other entries: open SQL in a new console) |
| `o` | Open SQL in a new console |
| `f` | Filter: all / tab / tab's connection |
| `/` | Search the history |
| `v` | View full SQL |
| `y` | Copy SQL |

## AI (panel focused)

| Key | Action |
|---|---|
| `Enter` | AI: send the question |
| `Ctrl+N` | AI: new conversation |
| `Ctrl+L` | AI: switch Read-only / Free mode |
| `Space` | AI: expand / collapse the call (call selected) |
| `y` | AI: copy the call's SQL (call selected) |
| `o` | AI: open the call's SQL in a new console (call selected) |

Typing goes to the question line at the bottom of the tab, so `Space`, `y` and `o` type
there; so does pasted text, with its line breaks turned into spaces. With the line empty, `↑` selects the last call the agent made and `↑`/`↓` move
between calls; the keys marked "call selected" then act on it. `Esc`, or typing a
character, goes back to the question line. `PgUp`/`PgDn` scroll the conversation. `F9`
stops the agent's answer; "AI: choose the model" and "AI: set the API key" are in the command
palette.

## Navigation (Files, Databases, Result and Output)

| Key | Action |
|---|---|
| `↑` / `k` | Up |
| `↓` / `j` | Down |
| `←` / `h` | Left / collapse / go to parent |
| `→` / `l` | Right / expand / open file |
| `PgUp` / `Ctrl+u` | Page up |
| `PgDn` / `Ctrl+d` | Page down |
| `Home` / `0` | First item (grid: first column) |
| `End` / `$` | Last item (grid: last column) |
| `Ctrl+Home` / `gg` | First row (grid: first cell) |
| `Ctrl+End` / `G` | Last row (grid: last loaded cell) |

With the vim keymap, each key is also listed with its vim equivalent (`^` is `0` too;
`Ctrl+u` / `Ctrl+d` move half a page). Counts work (`5j`, `3G`, `12gg`, up to 99999);
`gg` and `G` keep the column in the result grid, and `{n}G` past the loaded rows goes to
the last loaded row while more rows are fetched. The arrows always work.

## Completion (editor, both keymaps; with vim, in insert mode)

| Key | Action |
|---|---|
| `Ctrl+Space / Ctrl+@` | Open the list now |
| `Enter / Ctrl+Y` | Accept the suggestion |
| `Tab` | Accept and replace the rest of the word |
| `↑ / ↓ / Ctrl+N / Ctrl+P` | Move in the list |
| `Esc / Ctrl+E` | Close the list only |
| `prefix+Tab` | Expand the typed snippet prefix |
| `Tab / Shift+Tab` | Next / previous snippet field |

`Ctrl+P` is the command palette while the list is closed; with the list open it moves
up. With the vim keymap, `Ctrl+N` / `Ctrl+P` in insert mode open the list, as in vim
itself, so the palette is reached with `Esc` and then `Ctrl+P`. See
[Autocomplete and snippets](../guides/autocomplete-snippets.md).

## Vim (vim keymap)

| Key | Action |
|---|---|
| `i a I A o O` | Enter insert mode |
| `v / V / Ctrl+v` | Visual, visual line and visual block |
| `u / Ctrl+r` | Undo / redo |
| `.` | Repeat the last change |
| `gv` | Select the last selection again |
| `/ ? n N * #` | Search the text |
| `<Space>r` | Run the query |
| `<Space>e` | Explain the query |
| `<Space>E` | Explain analyze the query |
| `<Space>f` | Format SQL (the file or the selection) |
| `={motion} / == / =` | Format lines (motion, line, selection) |
| `:w` | Save the file |
| `:q` | Close the tab (or quit) |
| `:q!` | Close discarding changes |
| `:wq` | Save and close |
| `:e {file}` | Open a file |
| `:{N}` | Go to line N |
| `:s/a/b/g` | Substitute with a pattern |
| `:noh` | Clear the search highlight |

The help lists this section only while the vim keymap is on; see
[Vim mode](../guides/vim-mode.md) for everything it supports. With the vim keymap on, `Esc` in a
panel only cancels a pending count, filter or search and keeps the focus; leave a panel
with `F1`–`F4`, `Alt`+arrows or `Tab`.

With the standard keymap, `Ctrl+V` pastes from the system clipboard when there is one
(otherwise from databasetui's own clipboard); pasting through the terminal works as before.
With vim, `Ctrl+v` starts a visual block and `p` / `P` paste.
