---
title: Remapping keys
description: "Change any shortcut in config.toml: notation, conflicts and the list of configurable names."
---

Every action of the shortcut tables can get other keys in `config.toml`, and so can the
actions that are only in the command palette:

```toml
[keys]                       # global and outside-the-editor actions
run = ["F5", "Ctrl+Enter"]   # one key or a list; replaces the default keys
format = "Alt+Shift+F"
explain_analyze = []         # no key (still in the palette)
toggle_keymap = "Ctrl+Alt+K" # palette-only actions take keys too

[keys.files]
new_file = "n"

[keys.result]
copy = ["y", "Ctrl+C"]

[keys.vim]
leader = "Space"             # or ",", "\\", ...
run = "r"                    # the key after the leader
explain = "e"
explain_analyze = "E"
format = "f"
```

- **Replacing.** Setting an action replaces all of its default keys in that table; the
  actions you leave out keep theirs. `[]` leaves an action without a key (the palette still
  runs it). The help (`F12`), the palette, the status bar and the messages that name a key
  ("Press F5 to run", the Plan tab's footer) show your keys.
- **Notation.** The one the help shows: `Ctrl+`, `Alt+` and `Shift+` in any case, then one
  character, `F1`–`F12`, `Enter`, `Esc`, `Tab`, `Backspace`, `Delete`, `Insert`, `Home`,
  `End`, `PgUp`/`PageUp`, `PgDn`/`PageDown`, `Up`/`Down`/`Left`/`Right` (or `↑↓←→`) or
  `Space`. `Shift+Tab` is the back-tab key and `Shift+a` is `A`; with `Ctrl` or `Alt` the
  case of a letter does not matter (the help shows it uppercase: `Ctrl+E`). On keys that
  are not characters `Shift` counts: `Alt+Shift+←` is not `Alt+←`, and `Shift+F5` does
  not run.
- **Typing keys work outside the editor only.** In `[keys]`, a character without
  `Ctrl`/`Alt`, `Tab`, `Shift+Tab`, `Enter`, `Backspace`, `Delete`, `Esc`, the arrows,
  `Home`/`End` and `PgUp`/`PgDn` (alone or with `Shift`) work only while a panel has focus,
  like `?` for the help: with `run = "r"` the editor still types `r`. The panel tables
  (`[keys.files]`, `[keys.result]`, ...) work in their panel.
- **Conflicts never go unnoticed.** The same key on two actions that can be active together
  (a global key and any other; an outside-the-editor key and any panel's; two keys of one
  panel) shows a warning at startup naming the key and both actions, and the app keeps the
  default. When your key is another action's default key, yours is ignored: remap the
  other action too (`format = "Ctrl+F"` needs `find = "Ctrl+G"` or similar). Between two
  of your keys, the one further down the list below is ignored (conflicts with default
  keys are settled first, and an entry ignored only because of another one that was
  ignored too gets its keys back; the warnings describe the end result). An unknown table
  or action, or a key that cannot be read, also warns and keeps that action's default
  keys; the rest of the file still applies.
- **Hidden keys warn too.** Your key wins, with an informative warning, when it hides a
  key that would do something else there (your action's own default keys never warn):
  - a key that works in a panel (any key of a panel table, and any key of `[keys]`) on
    one of the panels' navigation keys: the arrows, `PgUp`/`PgDn` and `Home`/`End`, alone
    or with `Shift`, and `Ctrl+Home`/`Ctrl+End`; with `keymap = "vim"` also `h`/`j`/`k`/`l`,
    `0`–`9`, `g`, `G`, `^`, `$` and `Ctrl+D`/`Ctrl+U` (`focus_up = "Up"`, or
    `[keys.result] copy = "j"` with vim);
  - with the standard keymap, a global key on one of the editor's editing keys:
    `Ctrl+Z`/`Y`/`X`/`C`/`V`/`A` and `Ctrl+Space`/`Ctrl+@` (the autocomplete).
- **Vim.** With `keymap = "vim"`, a global key of yours on a `Ctrl` key vim uses
  (`Ctrl+D/U/R/V/O/I/A/X/N/P/E/Y/W/H/T/B/F`) shows an informative warning: your key wins
  over vim, as the default global keys do (see [Vim mode](../guides/vim-mode.md)). `[keys.vim]` sets
  the leader, one character without `Ctrl`/`Alt` (when it is not the space, the space moves
  one character right, as in vim), and the keys after it, distinct characters.
- **Not remappable**, as each keymap's conventions: the editing keys in the editor (arrows,
  `Ctrl+C`/`V`/`Z` of the standard keymap, vim's motions and operators), the panels'
  navigation keys, the autocomplete list's keys and the dialogs' keys. Key sequences
  (`Ctrl+K Ctrl+C`) are not supported, and a change needs a restart.

## Configurable names

The names, by table (the list order decides between two of your keys):

| Table | Name | Action |
|---|---|---|
| `[keys]` | `run` | Run statement |
| `[keys]` | `explain` | Explain |
| `[keys]` | `explain_analyze` | Explain analyze |
| `[keys]` | `format` | Format SQL |
| `[keys]` | `cancel` | Cancel run |
| `[keys]` | `commit` | Commit |
| `[keys]` | `rollback` | Rollback |
| `[keys]` | `choose_connection` | Choose connection |
| `[keys]` | `new_console` | New console |
| `[keys]` | `close_tab` | Close tab |
| `[keys]` | `next_tab` | Next tab |
| `[keys]` | `prev_tab` | Previous tab |
| `[keys]` | `save` | Save |
| `[keys]` | `quit` | Quit |
| `[keys]` | `help` | Help |
| `[keys]` | `toggle_files` | Files: show, focus, hide |
| `[keys]` | `toggle_databases` | Databases: show, focus, hide |
| `[keys]` | `toggle_result` | Result: show, focus, hide |
| `[keys]` | `toggle_output` | Output: show, focus, hide |
| `[keys]` | `fullscreen` | Editor fullscreen |
| `[keys]` | `focus_next` | Focus next panel |
| `[keys]` | `focus_prev` | Focus previous panel |
| `[keys]` | `focus_left` | Focus panel to the left |
| `[keys]` | `focus_right` | Focus panel to the right |
| `[keys]` | `focus_up` | Focus panel above |
| `[keys]` | `focus_down` | Focus panel below |
| `[keys]` | `resize_left` | Move divider left |
| `[keys]` | `resize_right` | Move divider right |
| `[keys]` | `resize_up` | Move divider up |
| `[keys]` | `resize_down` | Move divider down |
| `[keys]` | `reset_layout` | Reset panel sizes |
| `[keys]` | `back_to_editor` | Back to editor |
| `[keys]` | `command_palette` | Command palette |
| `[keys]` | `find` | Find |
| `[keys]` | `replace` | Replace |
| `[keys]` | `toggle_keymap` | Toggle standard/vim keymap |
| `[keys]` | `toggle_buttons` | Show/hide buttons |
| `[keys]` | `toggle_tx_mode` | Toggle autocommit/manual |
| `[keys]` | `reload_snippets` | Reload snippets |
| `[keys]` | `show_javascript` | Show generated JavaScript |
| `[keys]` | `toggle_ai` | AI: show, focus, hide |
| `[keys]` | `set_ai_key` | AI: set the API key |
| `[keys]` | `choose_ai_model` | AI: choose the model |
| `[keys.files]` | `open` | Open file / expand folder |
| `[keys.files]` | `new_file` | New file |
| `[keys.files]` | `new_folder` | New folder |
| `[keys.files]` | `rename` | Rename |
| `[keys.files]` | `delete` | Delete file |
| `[keys.files]` | `filter` | Filter the tree |
| `[keys.databases]` | `filter` | Filter the tree |
| `[keys.databases]` | `toggle` | Expand / collapse node |
| `[keys.databases]` | `new_connection` | New connection |
| `[keys.databases]` | `edit_connection` | Edit connection |
| `[keys.databases]` | `delete_connection` | Delete connection |
| `[keys.databases]` | `new_console` | New console on this connection |
| `[keys.databases]` | `reload` | Reload metadata |
| `[keys.result]` | `view_cell` | View value |
| `[keys.result]` | `prev_tab` | Previous result |
| `[keys.result]` | `next_tab` | Next result |
| `[keys.result]` | `copy` | Copy selection |
| `[keys.result]` | `copy_as` | Copy as… |
| `[keys.result]` | `export` | Export… |
| `[keys.result]` | `select_all` | Select all |
| `[keys.result]` | `select_column` | Select whole column |
| `[keys.result]` | `search` | Search the grid |
| `[keys.result]` | `next_match` | Next match |
| `[keys.result]` | `prev_match` | Previous match |
| `[keys.result]` | `text` | Result: grid or text |
| `[keys.plan]` | `prev_tab` | Previous result |
| `[keys.plan]` | `next_tab` | Next result |
| `[keys.plan]` | `toggle` | Expand / collapse plan node |
| `[keys.plan]` | `collapse` | Collapse plan node / parent (raw: scroll left) |
| `[keys.plan]` | `expand` | Expand plan node (raw: scroll right) |
| `[keys.plan]` | `details` | Plan node details |
| `[keys.plan]` | `raw` | Plan: tree / raw text |
| `[keys.plan]` | `copy_raw` | Copy plan text |
| `[keys.output]` | `filter` | Filter: all / tab / tab's connection |
| `[keys.output]` | `search` | Search the history |
| `[keys.output]` | `go_to_error` | Go to the error |
| `[keys.output]` | `reopen` | Open SQL in a new console |
| `[keys.output]` | `view_sql` | View full SQL |
| `[keys.output]` | `copy_sql` | Copy SQL |
| `[keys.ai]` | `send` | AI: send the question |
| `[keys.ai]` | `new_conversation` | AI: new conversation |
| `[keys.ai]` | `toggle_mode` | AI: switch Read-only / Free mode |
| `[keys.ai]` | `expand_call` | AI: expand / collapse the call |
| `[keys.ai]` | `copy_sql` | AI: copy the call's SQL |
| `[keys.ai]` | `open_in_console` | AI: open the call's SQL in a new console |
| `[keys.vim]` | `leader` | The leader (`Space` by default) |
| `[keys.vim]` | `run` | Run the query |
| `[keys.vim]` | `explain` | Explain the query |
| `[keys.vim]` | `explain_analyze` | Explain analyze the query |
| `[keys.vim]` | `format` | Format SQL (the file or the selection) |
