# DatabaseTUI

A fast terminal database client with a DataGrip-like workflow, written in Rust with
[ratatui](https://ratatui.rs). The binary is called `dbtui`.

> **Status: early development — milestone M3 (SQLite).** A vim keymap on top of the
> M1 foundation and the M2 productivity features; SQLite is the only database for now.

Available now:

- **Panels and editor (M1):** Files, Databases (connection tree), Output (execution
  history) and a paged Result grid; SQL editor tabs; run the statement under the cursor
  or a selection; saved connections.
- **Result (M2):** one result tab per statement; range selection (`Shift`+movement,
  `Ctrl+A`); copy in eight formats; export to a file (optionally re-running the query to
  get every row); a viewer for the whole value of a cell.
- **Editor (M2):** find and replace (literal or regex), `.editorconfig` support, a command
  palette (`Ctrl+P`), and files that remember their connection.
- **Session (M2):** tabs, connections, cursors and panels come back when you reopen the
  app, and unsaved changes survive a crash.
- **Output (M2):** filter by tab or connection, search with `/`, and view or copy the
  whole SQL of an entry.
- **Vim mode (M3):** an optional vim keymap for the editor (normal, insert, visual,
  visual line and visual block modes, operators, text objects, counts, `.`, search,
  `:` commands and a register tied to the clipboard) and vim navigation in the panels.
  With either keymap, `/` filters the Files and Databases trees and searches the Result
  grid.

Upcoming: PostgreSQL, MySQL and MariaDB, SSH tunnels, autocomplete and snippets. See the
roadmap below.

Also available in: [Português (Brasil)](docs/README.pt-BR.md).

## Usage

```sh
cargo run --release
# or: cargo build --release && ./target/release/dbtui
```

To try it with sample data, create a demo SQLite database (50 customers, 1200 orders)
and add it from the Databases panel with `a` (the path may start with `~`; relative paths
are resolved against the current directory):

```sh
scripts/demo-db.sh /tmp/demo.sqlite   # uses sqlite3, or falls back to `cargo run --example demo_db`
```

Then press `F6` to choose that connection for the current tab, type
`select * from orders;` and press `F5`.

### Keyboard shortcuts

The tables below list what the help dialog (`F12`) shows; a test checks that they match
the binding table in `src/app/keys.rs`.

**Global**

| Key | Action |
|---|---|
| `F5 / Ctrl+Enter` | Run statement |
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
| `F11 / Alt+m` | Editor fullscreen |
| `Tab / Shift+Tab` | Cycle focus (outside editor) |
| `Alt+← / Alt+→ / Alt+↑ / Alt+↓` | Move focus |
| `Esc` | Back to editor (outside the editor; standard keymap only) |

`F1`–`F4` (or `Alt+1`–`Alt+4`) show and focus a hidden panel, focus a visible one, and
hide the panel when it already has focus. Result and Output share the bottom dock.

**Files** (panel focused)

| Key | Action |
|---|---|
| `Enter` | Open file / expand folder |
| `a` | New file |
| `A` | New folder |
| `r` | Rename |
| `d` | Delete file (folders too) |
| `/` | Filter the tree |

**Databases** (panel focused)

| Key | Action |
|---|---|
| `Enter` | Expand / collapse node |
| `a` | New connection |
| `e` | Edit connection |
| `d` | Delete connection |
| `R` | Reload metadata |
| `/` | Filter the tree |

**Result** (panel focused)

| Key | Action |
|---|---|
| `[` | Previous result |
| `]` | Next result |
| `Enter` | View value |
| `y / Ctrl+C` | Copy selection |
| `Y` | Copy as… |
| `e` | Export… |
| `Ctrl+A` | Select all |
| `/` | Search the grid |
| `n` | Next match |
| `N` | Previous match |

`Shift` plus a movement key extends the selection to a range; `Ctrl+A` selects
everything loaded so far.

**Output** (panel focused)

| Key | Action |
|---|---|
| `Enter` | Go to the error (on other entries: open SQL in a new console) |
| `o` | Open SQL in a new console |
| `f` | Filter: all / tab / tab's connection |
| `/` | Search the history |
| `v` | View full SQL |
| `y` | Copy SQL |

**Navigation** (Files, Databases, Result and Output)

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

**Vim** (vim keymap)

| Key | Action |
|---|---|
| `i a I A o O` | Enter insert mode |
| `v / V / Ctrl+v` | Visual, visual line and visual block |
| `u / Ctrl+r` | Undo / redo |
| `.` | Repeat the last change |
| `gv` | Select the last selection again |
| `/ ? n N * #` | Search the text |
| `<Space>r` | Run the query |
| `:w` | Save the file |
| `:q` | Close the tab (or quit) |
| `:q!` | Close discarding changes |
| `:wq` | Save and close |
| `:e {file}` | Open a file |
| `:{N}` | Go to line N |
| `:s/a/b/g` | Substitute with a pattern |
| `:noh` | Clear the search highlight |

The help lists this section only while the vim keymap is on; see
[Vim mode](#vim-mode) for everything it supports. With the vim keymap on, `Esc` in a
panel only cancels a pending count, filter or search and keeps the focus; leave a panel
with `F1`–`F4`, `Alt`+arrows or `Tab`.

With the standard keymap, `Ctrl+V` pastes from the system clipboard when there is one
(otherwise from dbtui's own clipboard); pasting through the terminal works as before.
With vim, `Ctrl+v` starts a visual block and `p` / `P` paste.

### Result tabs

Every statement that returns rows gets its own result tab, and so does a statement that
fails (it shows the error). A statement without rows keeps its tab (the summary) only if
it is the last one and no other tab remains. A new run replaces all result tabs of the
editor tab; result tabs are not saved in the session.

### Copy and export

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
  query again on a new connection and streams every row to the file. It uses the
  connection that produced the result, even if the tab was switched to another one
  since; if that connection was deleted, the export fails with an error. `F9` cancels a
  running query; with nothing running it cancels the export in progress.

**Clipboard.** Copying always fills dbtui's internal clipboard and sends an OSC 52
sequence to the terminal (so it works over SSH). With a local desktop (macOS outside SSH;
Linux with `DISPLAY` or `WAYLAND_DISPLAY` outside SSH) it also fills the system
clipboard. Set `clipboard = "auto"` (default), `"osc52"` or `"system"` in `config.toml`.
OSC 52 is limited to 1,000,000 bytes of base64; a larger copy is not sent to the
terminal and a warning appears. In tmux, enable it with `set -g set-clipboard on`.

### Find and replace

`Ctrl+F` opens the find bar at the bottom of the editor (a single-line selection becomes
the query); `Ctrl+H` also shows the replacement. `Enter`/`↓` next match, `↑` previous,
`Tab` switches to the replacement (`Enter` there replaces the current match), `Alt+A`
replaces all (one undo step), `Alt+C` / `Alt+W` / `Alt+R` toggle case, whole word and
regex (with regex on, `$1` and `${name}` in the replacement expand to groups), `Esc`
closes it. While the bar is open, `Ctrl+C` / `Ctrl+X` / `Ctrl+V` copy, cut and paste the
active field and `Delete` does nothing, so they never edit the SQL behind the bar. At most
10,000 matches are highlighted.

### Command palette

`Ctrl+P` opens a fuzzy-searchable list of every action; `Enter` runs it. Typing `exp`
finds "Export…", for example.

### Filtering the trees and searching the grid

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

### Vim mode

Turn it on with `keymap = "vim"` in `config.toml` (the default is `"standard"`), or for
the current run with "Toggle standard/vim keymap" in the command palette (`Ctrl+P`; it
has no shortcut). The palette switch is not saved: dbtui never writes `config.toml`.
Switching puts every tab in normal mode (or back to the standard editor), ends an insert
in progress as one undo step and drops visual selections.

**Modes.** Normal, insert, visual, visual line and visual block. The mode is shown at the
left of the status bar, followed by the keys typed so far in vim notation (`2d`, `g`,
`<Space>`), and at the right of the editor's top border. The cursor is a block in normal
and visual mode, a bar in insert mode and on input lines, and an underline while an
operator or a char (`r`, `f`, `t`, …) is pending; the standard keymap and quitting give
the terminal its own cursor shape back. In normal mode `Esc` (or `Ctrl+C`) only cancels
pending keys.

**Commands.** Anything not listed is ignored in normal mode, as vim does without a bell.

- Motions: `h j k l w b e W B E 0 ^ $ gg G f F t T ; , % { }`, `Ctrl+d` / `Ctrl+u` (half
  the editor's height; a count is ignored), `n N * #`, `/` and `?`; the arrows, `Home`,
  `End`, `PgUp` and `PgDn` too. Counts go up to 99999 (`3w`, `5j`, `12G`, `12gg`);
  further digits are ignored.
- Operators `d c y` with a motion or a text object (`d2w`, `2dw`, `ci(`, `d/from<CR>`);
  `dd cc yy D C x X s S Y J r ~ p P o O i a I A`; `u`, `Ctrl+r` and `.`; `gv`;
  `v V Ctrl+v`; `:`; `<Space>r`.
- Text objects: ``iw aw iW aW i" a" i' a' i` a` i( a( ib ab i) a) i[ a[ i] a] i{ a{ iB
  aB ip ap`` (a count on a text object is ignored). Quote objects take the pair on the
  cursor's line, or the first one ahead on it; a doubled quote inside (`'it''s'`) is an
  escape, as in SQL, and a backslash is not special. Brackets span lines.
- In visual modes: motions, text objects, `d x c s y p P r ~ u U J o O $ :`, `<Space>r`
  and `F5`; `I` and `A` in visual block only (there `O` goes to the other corner on the
  same line).
- Not supported: macros, named registers, marks other than `'<` and `'>`, `>` and `<`,
  `gu` / `gU`, replace mode (`R`), `Ctrl+a` / `Ctrl+x`, `H M L`, `zz`.

Insert mode types chars, `Enter` (keeping the indentation), `Backspace`, `Delete` and
`Tab` (indenting as `.editorconfig` says); the arrows, `Home`, `End`, `PgUp` and `PgDn`
move without leaving it (and `.` repeats them). `Esc` or `Ctrl+C` goes back to normal
mode with the cursor one char to the left. Vim's insert-mode chords (`Ctrl+W`, `Ctrl+U`,
`Ctrl+R`, `Ctrl+O`) do not exist. A paste through the terminal types the text in insert
mode; in normal and visual mode it goes in at the cursor like a charwise `P` (one undo
step, still in normal mode).

**Global shortcuts come first.** Every shortcut of the Global table works in any vim
mode, insert included, and in the middle of a pending command: `Ctrl+W` closes the tab,
`Ctrl+H` opens replace, `Ctrl+F` find and `Ctrl+T` a new console, as in the standard
keymap. Vim only uses chords the table leaves free: `Ctrl+r`, `Ctrl+v`, `Ctrl+d`,
`Ctrl+u` and `Ctrl+c` (which is `Esc`). The find bar (`Ctrl+F`, `Ctrl+H`) works as usual.

**Register and clipboard.** There is one register, the unnamed one. Every yank, delete
and change fills it and also copies the text to the clipboard (OSC 52 and, when there is
one, the system clipboard — like vim with `clipboard=unnamedplus`; the limits under
[Copy and export](#copy-and-export) apply). `p` / `P` read the clipboard, so text copied
anywhere else (a grid cell with `y`, another program) pastes too: when it is the
register's own text it keeps the register's kind (charwise, linewise or block); otherwise
it pastes linewise if it ends in a line break and charwise if not. A paste whose text
arrives from the system clipboard after the buffer changed is dropped with a message.
A paste or a counted insert of more than 10,000,000 chars is refused (`Count too
large`).

**Undo and repeat.** One change is one undo step: the command and the insert it opened,
a `.`, a `:s`, a block insert with its copies. `u` puts the cursor at the start of the
change. `.` repeats the last change; `{n}.` replaces its count (after `d3w`, `2.`
deletes two words). A change made in visual mode repeats on a region of the same shape
from the cursor. Motions, yanks, `u` / `Ctrl+r` and `:` commands are not repeated.

**Search.** `/` (forward) and `?` (backward) take a pattern in the
[`regex` crate syntax](https://docs.rs/regex/latest/regex/#syntax), plus `\<` and `\>`
(word boundaries, both become `\b`) and `\c` / `\C` anywhere in it (ignore / match
case; `\c` wins if both appear). Searches match case by default. `n` / `N` go to the
next / previous match; past the end the search wraps with a message. An empty pattern
(`/<CR>`) repeats the last one, and `/` and `?` work after an operator too
(`d/from<CR>`). While you type, the matches of the text typed so far are highlighted (an
invalid pattern shows nothing, and is reported only on `Enter`); after `Enter` they stay
highlighted until `:noh`, and a new search turns the highlight on again. `*` / `#` search
for the word under the cursor as a whole word, matching case.

**`:` commands.** The command line takes the last line of the editor. It accepts chars,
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

**Visual block.** `Ctrl+v` selects a rectangle. `I` inserts before the block on every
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

**Running.** `<Space>r`, `F5` and `Ctrl+Enter` run the statement under the cursor; in
visual mode they run the selected text (in a block, the text `y` would copy) and the
selection stays. The leader is `Space`, with no timeout; the leader followed by any key
other than `r` does nothing.

**Panels.** In Files, Databases, Result and Output the vim keymap adds `h j k l`, `gg`,
`G`, `{n}G`, `{n}gg`, `0`, `^`, `$`, `Ctrl+d` / `Ctrl+u` and counts to the arrows (see
the Navigation table): `h` / `l` collapse and expand in the trees (`l` on a file opens
it) and move between columns in the grid. The pending count shows in the status bar.
`Esc` in a panel cancels a pending count, filter or search and never takes the focus
away from the panel; leave it with `F1`–`F4`, `Alt`+arrows or `Tab`.

### Output

The Output records a large `SELECT` at its first page as `500+ rows` (like DataGrip)
and updates that entry when the query ends: the final count once all pages have been
loaded (scroll to the end, e.g. with `Ctrl+End`), the error if a later page fails, or
the rows loaded so far (still with `+`) when you stop it. The entry keeps the time to
the first page. `f` cycles the filter between all entries, the current tab and the
tab's connection; the tab filter also finds runs of earlier sessions of a restored tab.
`/` filters the loaded entries by SQL, connection or error, ignoring case and accents.

### Session and drafts

dbtui saves `session.toml` every 5 seconds when something changed and on quit: open
tabs (files by their path in the workspace, consoles with their text), each tab's
connection, cursors, the active tab and which panels are visible. Reopening restores
them; a file that disappeared is dropped with a warning. Because consoles are saved
with the session, quitting only asks for confirmation when a file tab has unsaved
changes. A corrupt `session.toml` is renamed to `session.toml.bak` and dbtui starts with
an empty console and a warning.

Every 5 seconds each unsaved tab whose text changed is also written to
`drafts/<tab key>.sql`. Saving or closing the tab deletes its draft, and so does a normal
quit. After a crash, a draft replaces the text of the restored tab with the same key
(one undo step, the tab stays unsaved); a draft with no tab opens as a console. A status
message tells you when this happens.

Only one dbtui saves the session and drafts of a data folder at a time (it locks
`instance.lock` there). Another dbtui started over the same folder warns that its session
and drafts will not be saved: it opens with an empty console, never touches the first
one's files, and asks before quitting with unsaved consoles.

A file remembers the connection you chose for it (`file-connections.toml`, keyed by its
path in the workspace); renaming or deleting it in Files updates that index.

### Configuration

`~/.config/databasetui/config.toml` (all keys optional; an invalid file means defaults
and a warning in the status bar):

```toml
language = "en"        # or "pt-BR"; otherwise LANG/LC_ALL decides
clipboard = "auto"     # "auto", "osc52" or "system"
keymap = "standard"    # or "vim"

[editor]               # defaults for consoles and for files without .editorconfig
indent_style = "space" # or "tab"
indent_size = 4
# tab_width = 4        # defaults to indent_size
insert_final_newline = false
trim_trailing_whitespace = false
```

For files in the workspace, `.editorconfig` files inside the workspace folder apply
(those in folders above its root are ignored): `indent_style`, `indent_size`,
`tab_width`, `insert_final_newline` and `trim_trailing_whitespace`. Saving applies the
settings as a single undo step.

### Known limitations

- Statements are split on `;` and blank lines without a full SQL parser, so a
  `CREATE TRIGGER ... BEGIN ...; END` body (or any statement containing `;` or a blank
  line) is split into broken pieces.
- When a selection runs several statements, a `SELECT` that is not the last one stops
  after its first page of 500 rows (recorded as `500+ rows`) so the statements after
  it are not held up; run it on its own to page through all of its rows. Writes with
  `RETURNING` always run to completion.
- Many terminals send `Ctrl+Backspace` as `Ctrl+H` (byte `0x08`), so it opens find and
  replace instead of deleting a word.
- "All rows" export re-runs only read-only statements (a `SELECT`, or a `WITH` without
  `INSERT`/`UPDATE`/`DELETE`/`REPLACE`/`MERGE`) on a new connection; for anything else
  only the loaded rows can be exported.
- With the system clipboard in use, a very large copy is formatted on the UI thread and
  can pause the interface for a moment.
- A copy above the OSC 52 limit (1,000,000 base64 bytes) is not sent to the terminal;
  see the clipboard notes above.
- `trim_trailing_whitespace` from `.editorconfig` also trims inside multi-line SQL string
  literals.
- A `.part` file left behind by a crash blocks exporting to that destination until you
  remove it.
- The pretty-printed JSON in the value viewer is for reading; copying gives the original
  text.
- Vim mode: global shortcuts win over vim in every mode, so in insert mode `Ctrl+W`
  closes the tab instead of deleting a word (and `Ctrl+H` opens replace).
- Vim mode: visual block columns are chars, not screen columns, so with tabs or wide
  characters a block can look ragged.
- Vim mode: search and `:s` patterns use the `regex` crate syntax (plus `\<`, `\>`, `\c`
  and `\C`), not vim's own regex dialect (`\v`, `\(…\)`, `\{n}` and the like).
- Vim mode: no macros, named registers, marks other than `'<` / `'>`, `>` / `<`,
  `gu` / `gU`, replace mode, `Ctrl+a` / `Ctrl+x`, `H M L` or `zz`.
- Switching the keymap from the command palette lasts until you quit; set `keymap` in
  `config.toml` to keep it.
- The Databases filter only sees the nodes already loaded (expand a connection or schema
  first).
- The grid search only sees the loaded rows (scroll to the end, e.g. with `G` or
  `Ctrl+End`, to load the rest); on a very large result it pauses after 250,000 cells and
  `n` / `N` go on from there.

### Language

The interface is available in English and Brazilian Portuguese. The language is picked
from `language = "en"` or `"pt-BR"` in `config.toml`; without it, `LANG`/`LC_ALL`
starting with `pt` selects Portuguese, anything else English.

### Files and data

| Path | Contents |
|---|---|
| `~/.config/databasetui/config.toml` | settings (`language`, `clipboard`, `keymap`, `[editor]`) |
| `~/.config/databasetui/connections.toml` | saved connections (never contains passwords) |
| `~/.local/share/databasetui/workspace/` | your SQL files (and their `.editorconfig`) |
| `~/.local/share/databasetui/history.sqlite` | execution history (mode 0600, last 5,000 entries) |
| `~/.local/share/databasetui/session.toml` | open tabs, connections, cursors and panels (mode 0600) |
| `~/.local/share/databasetui/file-connections.toml` | the connection each workspace file remembers |
| `~/.local/share/databasetui/drafts/` | unsaved-tab drafts, deleted on a normal quit (directory 0700, files 0600) |
| `~/.local/share/databasetui/instance.lock` | locked by the dbtui that owns the session and drafts (mode 0600) |

Set `DATABASETUI_HOME=<dir>` to use `<dir>/config` and `<dir>/data` instead.

## Roadmap

Details in [docs/superpowers/plans/2026-11-28-roadmap.md](docs/superpowers/plans/2026-11-28-roadmap.md).

| Milestone | Goal |
|---|---|
| M1 | Foundation and end-to-end SQLite: panels, editor tabs, run the statement under the cursor, paged result grid, history |
| M2 (done) | Editor and result productivity: copy/export, search/replace, command palette, session restore |
| M3 (done) | Vim mode |
| M4 | PostgreSQL, MySQL and MariaDB |
| M5 | SSH tunnel |
| M6 | Autocomplete and snippets |
| M7 | EXPLAIN and SQL formatting |
| M8 | Polish: mouse, themes, remappable keys, packaging |

## Build and test

```sh
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

See [CONTRIBUTING.md](CONTRIBUTING.md) and [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT)
at your option.
