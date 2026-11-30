# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Crate scaffold, open source foundation, i18n (`en`, `pt-BR`) and application paths.
- Milestone M1: terminal UI with Files, Databases, Result and Output panels, and focus/panel toggles.
- SQL editor tabs with syntax highlighting, files in a workspace folder, and per-tab connections.
- SQLite support: saved connections (no passwords), metadata tree (tables, views, columns, keys, indexes).
- Run the statement under the cursor or a selection, with cancellation and a paged result grid (500 rows per page).
- Execution history in the Output panel, persisted in `history.sqlite` (5,000 entries).
- Help dialog and status bar generated from the global shortcut table.
- `scripts/demo-db.sh` and `examples/demo_db.rs` to create a demo SQLite database.
- Milestone M2, editor and result productivity:
  - One Result tab per statement of a multi-statement run that returns rows or fails,
    switched with `[` / `]`.
  - Command palette (`Ctrl+P`) with fuzzy matching over every action.
  - Range selection in the Result grid (`Shift`+movement, `Ctrl+A`) and copy (`y`,
    `Ctrl+C`; `Y` to choose the format) in eight formats: CSV, TSV, JSON, JSON Lines,
    Markdown, SQL INSERT, HTML and aligned text.
  - System clipboard through OSC 52 and `arboard`, with `clipboard = "auto" | "osc52" |
    "system"` in `config.toml`; `Ctrl+V` pastes from the system clipboard.
  - Export of a result to a file (`e`), written in the background through a `.part`
    file; "all rows" re-runs a read-only query on a new connection to the connection that
    produced the result and streams it.
  - Text viewer (`Enter`) for the whole value of a cell and for the SQL of an Output
    entry, with line wrapping and pretty-printed JSON.
  - Output: filter by current tab or the tab's connection (`f`), search (`/`), view the
    full SQL (`v`) and copy it (`y`).
  - Find and replace in the editor (`Ctrl+F`, `Ctrl+H`) with case, whole-word and regex
    options and replace-all as one undo step; while the bar is open, `Ctrl+C`, `Ctrl+X`
    and `Ctrl+V` act on its field and `Delete` never edits the SQL.
  - `config.toml` settings (`language`, `clipboard`, `[editor]`) and `.editorconfig`
    support (`indent_style`, `indent_size`, `tab_width`, `insert_final_newline`,
    `trim_trailing_whitespace`) for files in the workspace.
  - Files remember their connection (`file-connections.toml`).
  - Session restore (`session.toml`: tabs, connections, cursors, panels) and automatic
    drafts of unsaved tabs (`drafts/`), recovered after a crash. A second instance over
    the same data folder (`instance.lock`) warns and saves no session or drafts, so it
    never overwrites the first one's.
  - Documentation of every M2 feature in the READMEs, plus a test that keeps the README
    shortcut tables in sync with the binding table.
- Milestone M3, vim mode:
  - `keymap = "standard" | "vim"` in `config.toml`, and "Toggle standard/vim keymap" in
    the command palette (for the current run only; palette-only actions are listed in
    `Action::PALETTE_ONLY`).
  - A vim engine for the editor (`editor::vim`, one state per tab plus the state vim
    shares between tabs): normal, insert, visual, visual line and visual block modes;
    motions with counts; the `d`, `c` and `y` operators and the editing commands;
    text objects (words, quotes with SQL's doubled-quote escape, brackets, paragraphs);
    `u` / `Ctrl+r`; `.`; `gv`; and `<Space>r` to run.
  - One unnamed register that also fills the clipboard; `p` / `P` read the clipboard, so
    text copied elsewhere pastes too.
  - Visual block with `I`, `A` (also after `$`), `c`, `r`, case changes, block yank and
    block put.
  - Search with `/`, `?`, `n`, `N`, `*` and `#` (the `regex` crate syntax plus `\<`,
    `\>`, `\c`, `\C`), with the matches highlighted until `:noh`.
  - `:` commands: `:w`, `:w {file}`, `:q`, `:q!`, `:wq`, `:x`, `:e {file}`, `:{N}`,
    `:[range]s/pattern/replacement/[flags]` and `:noh`.
  - The mode label in the status bar and on the editor border, the pending keys, and the
    terminal cursor shape following the mode (restored on exit).
  - Vim navigation in the Files, Databases, Result and Output panels (`h j k l`, `gg`,
    `G`, `{n}G`, `0`, `^`, `$`, `Ctrl+d` / `Ctrl+u`, counts); with vim, `Esc` in a panel
    cancels what is pending and keeps the focus.
  - `/` filters the Files tree (the whole workspace, up to 10,000 entries) and the
    Databases tree (the loaded nodes), keeping the ancestors of each match.
  - `/` searches the loaded cells of the Result grid, with `n` / `N` and the matches
    highlighted; `Ctrl+A` in the grid is an action of the binding table.
  - Help sections for Files, Databases, Navigation and, with vim on, Vim; the README
    tables of all of them are checked against the code.
  - Documentation of the vim mode in the READMEs, `docs/ARCHITECTURE.md` and
    `CONTRIBUTING.md`.

### Changed

- Dates and times use `jiff` instead of the unmaintained `chrono` (RUSTSEC-2026-0543).
- `F1`–`F4` / `Alt+1`–`Alt+4` show and focus a hidden panel, focus a visible one and hide
  it only when it already has focus.
- The help dialog also lists the Files, Databases and Output keys, and scrolls.
- The Output shows the date of entries from previous days.
- The minimum supported Rust version is declared (`rust-version = "1.94"`).
- Global shortcuts, help and status bar come from a single `Action` enum and binding
  table (`app::keys`); the help also lists the Result and Output keys.
- Quitting asks for confirmation only for unsaved file tabs; consoles are kept by the
  session.
- `ResultSet` keeps its rows and columns private, so the column-width cache cannot be
  bypassed.
- The Files and Databases keys moved from the panel widgets into the binding table
  (`Panel(Files)`, `Panel(Databases)` scopes), so the palette lists them too; the four
  panels move through one navigation layer (`app::nav`).
- `Esc` back to the editor is a standard-keymap binding only.
- The Output search is a shared panel input line (`ui::input_line::LineInput`): AltGr
  characters can be typed, leaving the panel ends the editing and keeps the text, and an
  Output emptied by its filter says that nothing matches.
- The buffer has undo groups; `Ctrl+Z` restores the selection that existed before the
  edit.
- The help groups related actions by their shared title instead of by the `Alt+` prefix
  of their keys.
- pt-BR delete titles read "Excluir", like the dialogs.

### Fixed

- A multi-statement run no longer stalls behind a paged `SELECT` that is not its last
  statement: that query stops at its first page and the following statements run.
  Scrolling to its end never asks for more rows, and the editor tab keeps showing the
  run as busy (`▶`) until the following statements have run.
- A connection failure is recorded in the Output instead of being lost.
- The Result title reads `500+ rows` like the Output, keeps the `+` after `F9` stops a
  paged result, and no longer shows `0 ms` while the time is unknown.
- SQLite paths in the connection form expand a leading `~` and are made absolute.
- Saving a file deleted outside dbtui recreates it; saves keep the file's permissions
  and never write through a leftover temporary file.
- Metadata errors in the Databases tree are localized.
- A paged query recorded in the Output at its first page is updated with its final
  outcome (row count, error, or stop), and a write with `RETURNING` followed by other
  statements records its rows affected instead of the rows shown.
- Plain-letter shortcuts match case-sensitively (`f` is not `F`).
- The Output entry of a paged query discarded by a new run or by closing the tab is
  updated with the rows loaded so far.
- Pretty-printed JSON in the value viewer keeps the original text for copying.
- Export never re-runs a write (only read-only statements) and refuses a destination
  whose `.part` file is busy.
- Drafts are kept on exits that were not confirmed, orphan drafts are kept, and session
  warnings are not lost.
- The connection picker scrolls, the connection form keeps typed values when the store
  is read-only, a detached tab no longer keeps the file's title, CI no longer cancels
  runs on `main`, and workspace writes fsync the parent directory.
- Editor edges: `PageUp` on the first line goes to column 0, `PageDown` on the last line
  to its end, `Home` on a line of only spaces always goes to column 0, and `Tab` finds
  the next tab stop by display column (after a tab or a wide character).
- The find bar searches from the cursor left by a replace or an undo, and toggling an
  option keeps the current match when it still matches.
- `Y` in the grid without a result says there is nothing to copy instead of opening the
  dialog, and a new result drops the old selection anchor.

### Known limitations

- `Ctrl+Backspace` arrives as `Ctrl+H` in many terminals and opens Replace.
- "Export all" re-runs only read-only statements on a new connection.
- With the system clipboard in use, a very large copy is formatted synchronously.
- OSC 52 copies are capped at 1,000,000 base64 bytes (tmux needs `set -g
  set-clipboard on`).
- `trim_trailing_whitespace` also trims inside multi-line SQL string literals.
- A `.part` file left by a crash blocks exporting to that file until it is removed.
- Vim mode: global shortcuts take priority in insert mode (`Ctrl+W` closes the tab);
  visual block columns are chars; patterns use the `regex` crate syntax; no macros or
  named registers; the palette's keymap switch is not saved.
- The Databases filter only sees loaded nodes, and the grid search only loaded rows (a
  search over a very large result pauses and `n` / `N` continue it).
