---
title: Vim mode
description: The vim keymap and what it supports.
---

An optional vim keymap for the editor, plus vim navigation in the panels. This page covers turning it on, the modes, commands, search, `:` commands, visual block and formatting; the table of vim keys is in [Shortcuts](../reference/shortcuts.md#vim-vim-keymap).

![Editing in Vim mode](../../media/vim.gif)

Turn it on with `keymap = "vim"` in `config.toml` (the default is `"standard"`), or for
the current run with "Toggle standard/vim keymap" in the command palette (`Ctrl+P`; it
has no shortcut). The palette switch is not saved: databasetui never writes `config.toml`.
Switching puts every tab in normal mode (or back to the standard editor), ends an insert
in progress as one undo step and drops visual selections. In insert mode `Ctrl+N` and
`Ctrl+P` open and move in the completion list, as in vim itself, so the palette is
`Esc` then `Ctrl+P` (in normal mode `Ctrl+P` opens it directly).

## Modes

Normal, insert, visual, visual line and visual block. The mode is shown at the
left of the status bar, followed by the keys typed so far in vim notation (`2d`, `g`,
`<Space>`), and at the right of the editor's top border. The cursor is a block in normal
and visual mode, a bar in insert mode and on input lines, and an underline while an
operator or a char (`r`, `f`, `t`, …) is pending; the standard keymap and quitting give
the terminal its own cursor shape back. In normal mode `Esc` (or `Ctrl+C`) only cancels
pending keys.

Moving the focus to a panel, or switching tabs, ends an insert in the tab you leave as
`Esc` does: a count or a block insert is applied and the whole command is one undo step
(which `.` repeats). A visual mode stays, selection included, and is still there when
you come back; meanwhile a run (`F5`) and the AI's editor context use that selection. A
pending command or the `:` line is dropped. Opening a dialog (the palette, the help,
"Save as") keeps the mode, insert included. While a panel has the focus, the status bar
shows that panel's mode.

## Commands

Anything not listed is ignored in normal mode, as vim does without a bell.

- Motions: `h j k l w b e W B E 0 ^ $ gg G f F t T ; , % { }`, `Ctrl+d` / `Ctrl+u` (half
  the editor's height; a count is ignored), `n N * #`, `/` and `?`; the arrows, `Home`,
  `End`, `PgUp` and `PgDn` too. Counts go up to 99999 (`3w`, `5j`, `12G`, `12gg`);
  further digits are ignored.
- Operators `d c y =` with a motion or a text object (`d2w`, `2dw`, `ci(`, `d/from<CR>`,
  `=ip`); `dd cc yy == D C x X s S Y J r ~ p P o O i a I A`; `u`, `Ctrl+r` and `.`; `gv`;
  `v V Ctrl+v`; `:`; `<Space>r`, `<Space>e`, `<Space>E` and `<Space>f`.
- Text objects: ``iw aw iW aW i" a" i' a' i` a` i( a( ib ab i) a) i[ a[ i] a] i{ a{ iB
  aB ip ap`` (a count on a text object is ignored). Quote objects take the pair on the
  cursor's line, or the first one ahead on it; a doubled quote inside (`'it''s'`) is an
  escape, as in SQL, and a backslash is not special. Brackets span lines.
- In visual modes: motions, text objects, `d x c s y p P r ~ u U J o O $ : =`,
  `<Space>r`, `<Space>e`, `<Space>E`, `<Space>f` and `F5`; `I` and `A` in visual block
  only (there `O` goes to the other corner on the same line).
- Not supported: macros, named registers, marks other than `'<` and `'>`, `>` and `<`,
  `gu` / `gU`, replace mode (`R`), `Ctrl+a` / `Ctrl+x`, `H M L`, `zz`.

Insert mode types chars, `Enter` (keeping the indentation), `Backspace`, `Delete` and
`Tab` (indenting as `.editorconfig` says); the arrows, `Home`, `End`, `PgUp` and `PgDn`
move without leaving it (and `.` repeats them). `Esc` or `Ctrl+C` goes back to normal
mode with the cursor one char to the left. Vim's insert-mode chords (`Ctrl+W`, `Ctrl+U`,
`Ctrl+R`, `Ctrl+O`) do not exist. A paste through the terminal types the text in insert
mode; in normal and visual mode it goes in at the cursor like a charwise `P` (one undo
step, still in normal mode).

## Global shortcuts come first

Every shortcut of the [Global table](../reference/shortcuts.md#global) works in any vim
mode, insert included, and in the middle of a pending command: `Ctrl+W` closes the tab,
`Ctrl+H` opens replace, `Ctrl+F` find and `Ctrl+T` a new console, as in the standard
keymap. Vim only uses chords the table leaves free: `Ctrl+r`, `Ctrl+v`, `Ctrl+d`,
`Ctrl+u` and `Ctrl+c` (which is `Esc`). The find bar (`Ctrl+F`, `Ctrl+H`) works as usual.
The leader (`<Space>`) and the keys after it can be changed in `[keys.vim]` (see
[Remapping keys](../customization/remapping-keys.md)). For example, with `,` as the leader and `x` to explain:

```toml
[keys.vim]
leader = ","
run = "r"        # ,r runs
explain = "x"    # ,x explains
explain_analyze = "X"
```

## Register and clipboard

There is one register, the unnamed one. Every yank, delete
and change fills it and also copies the text to the clipboard (OSC 52 and, when there is
one, the system clipboard — like vim with `clipboard=unnamedplus`; the limits under
[Copy and export](results.md#copy-and-export) apply). `p` / `P` read the clipboard, so text copied
anywhere else (a grid cell with `y`, another program) pastes too: when it is the
register's own text it keeps the register's kind (charwise, linewise or block); otherwise
it pastes linewise if it ends in a line break and charwise if not. A paste whose text
arrives from the system clipboard after the buffer changed is dropped with a message.
A paste or a counted insert of more than 10,000,000 chars is refused (`Count too
large`).

## Undo and repeat

One change is one undo step: the command and the insert it opened,
a `.`, a `:s`, a block insert with its copies. `u` puts the cursor at the start of the
change. `.` repeats the last change; `{n}.` replaces its count (after `d3w`, `2.`
deletes two words). A change made in visual mode repeats on a region of the same shape
from the cursor. Motions, yanks, `u` / `Ctrl+r` and `:` commands are not repeated.

## Search

`/` (forward) and `?` (backward) take a pattern in the
[`regex` crate syntax](https://docs.rs/regex/latest/regex/#syntax), plus `\<` and `\>`
(word boundaries, both become `\b`) and `\c` / `\C` anywhere in it (ignore / match
case; `\c` wins if both appear). Searches match case by default. `n` / `N` go to the
next / previous match; past the end the search wraps with a message. An empty pattern
(`/<CR>`) repeats the last one, and `/` and `?` work after an operator too
(`d/from<CR>`). While you type, the matches of the text typed so far are highlighted (an
invalid pattern shows nothing, and is reported only on `Enter`); after `Enter` they stay
highlighted until `:noh`, and a new search turns the highlight on again. `*` / `#` search
for the word under the cursor as a whole word, matching case.

## `:` commands

The command line takes the last line of the editor. It accepts chars,
`Backspace` (on an empty line it closes the line), `Ctrl+U` (clears it), `Enter` and
`Esc`; there is no history. Global shortcuts still work while it is open.

- `:w` saves the file; on a console without a file it opens "Save as", like `Ctrl+S`.
  `:w!` is the same.
- `:w {file}` (or `:w! {file}`) saves as `{file}`, a path relative to the workspace root
  that must stay inside it. Like "Save as", it creates a new file (adding `.sql` when the
  name has no extension) and never overwrites an existing one; naming the tab's own file
  just saves it.
- `:q` closes the tab like `Ctrl+W` (a tab with unsaved changes asks first); on the last
  tab it quits like `Ctrl+Q`. `:q!` closes the tab discarding its changes without asking,
  and on the last tab quits.
- `:wq` and `:x` save the tab if it has changes, then close it only if it is clean: on a
  console without a file they open "Save as" and keep the tab, and a failed save keeps it
  too.
- `:e {file}` opens an existing file of the workspace (or switches to its tab). A missing
  file or one outside the workspace is an error and nothing is created; `:e` without a
  file is an error too.
- `:{N}` goes to line N (clamped to the text), on its first non-blank char.
- `:[range]s/pattern/replacement/[flags]` substitutes, line by line. The range is `%` or
  one or two addresses `a,b`, each `N`, `.`, `$`, `'<` or `'>` with optional `+N` / `-N`;
  without one, the cursor's line. Any punctuation works as the delimiter except `\`, `"`
  and `|` (`:s#a#b#`). Flags: `g` (every match on a line), `i` / `I` (ignore / match
  case). The pattern uses the search syntax above, and an empty one means the last
  search. In the replacement, `&` and `\0` are the match, `\1`–`\9` its groups, `\r` and
  `\n` a line break, `\t` a tab, and `\&`, `\\` and a backslash before the delimiter
  stand for the char itself. It is one undo step, becomes the last search (highlighted),
  and the status bar says `{n} substitutions on {lines} lines`; no match is an error.
- `:noh` (or `:nohlsearch`) turns the search highlight off.

`:` in visual mode opens the line with `'<,'>` already typed, and a count before `:`
gives a range (`3:` opens `:.,.+2`). Commands also take their full or abbreviated vim
names (`:write`, `:quit`, `:xit`, `:edit`, `:sub`, `:nohl`).

## Visual block

`Ctrl+v` selects a rectangle. `I` inserts before the block on every
line that reaches its left column (shorter lines stay as they are); `A` appends after the
block, padding short lines with spaces, and after `$` it appends at the end of every
line; `c` deletes the block and inserts like `I`. The text typed shows up on the other
lines when you leave insert mode with `Esc`; if it contains a line break, only the first
line gets it. `y` copies the block (its lines joined by line breaks) and `p` / `P` put a
copied block as a block. Columns are chars, as in the rest of the editor: with tabs or
wide characters the highlighted block can look ragged, but it is exactly what gets
edited.

For example, to turn a list of values into SQL literals:

```text
10       '10',
20   →   '20',
300      '300',
```

type `gg<C-v>GI'<Esc>gv$A',<Esc>`: `gg` goes to the first line, `Ctrl+v` starts a block,
`G` stretches it to the last line, `I'<Esc>` puts `'` before every line, `gv` selects the
block again, `$` extends it to the end of every line and `A',<Esc>` appends `',` to each
one. `G$x` then drops the last comma.

## Running

`<Space>r`, `F5` and `Ctrl+Enter` run the statement under the cursor; in
visual mode they run the selected text (in a block, the text `y` would copy) and the
selection stays. `<Space>e` and `<Space>E` explain the same text, as `Ctrl+E` and `Alt+E`
do (EXPLAIN and EXPLAIN ANALYZE). The leader is `Space`, with no timeout; the leader
followed by any key other than `r`, `e`, `E` or `f` does nothing.

## Formatting

`=` is an operator, as `d` and `y` are, and always works on whole lines:
`=ip` formats the paragraph (usually the statement), `==` the cursor's line (`3==` three
lines), `=G` down to the end and `=gg` up to the top; in visual modes `=` formats the
lines the selection touches (in a block, the block's lines). `.` repeats it and `u` undoes
it in one step. `<Space>f` formats the whole file, or the selected lines in visual mode,
as `Ctrl+Alt+L` does, and is not repeated by `.`. The cursor stays on the same token.

## Panels

In Files, Databases, Result and Output the vim keymap adds `h j k l`, `gg`,
`G`, `{n}G`, `{n}gg`, `0`, `^`, `$`, `Ctrl+d` / `Ctrl+u` and counts to the arrows (see
the [Navigation table](../reference/shortcuts.md#navigation-files-databases-result-and-output)): `h` / `l` collapse and expand in the trees (`l` on a file opens
it) and move between columns in the grid. The pending count shows in the status bar.
`Esc` in a panel cancels a pending count, filter or search and never takes the focus
away from the panel; leave it with `F1`–`F4`, `Alt`+arrows or `Tab`.

The result grid starts in normal mode, where the keys only move. `v` selects a range of
cells, `V` whole rows and `Ctrl+v` whole columns (every loaded row, growing as more rows
arrive); the status bar shows VISUAL, VISUAL LINE or VISUAL BLOCK. In a visual mode
every move extends the selection, `o` goes to its other corner, `y` copies it and goes
back to normal mode, and `Esc` or the same key again leaves it. Leaving the panel keeps
the visual mode and its selection for when you come back. See the
[Result table](../reference/shortcuts.md#result-panel-focused).
