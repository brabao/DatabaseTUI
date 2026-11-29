# DatabaseTUI

A fast terminal database client with a DataGrip-like workflow, written in Rust with
[ratatui](https://ratatui.rs). The binary is called `dbtui`.

> **Status: early development — milestone M1 (SQLite).** The foundation works end to
> end with SQLite only.

Available now (M1): panels for Files, Databases (connection tree), Output (execution
history) and a paged Result grid; SQL editor tabs; run the statement under the cursor
or a selection; saved connections.

Upcoming: PostgreSQL, MySQL and MariaDB, a vim keymap, SSH tunnels, autocomplete and
snippets. See the roadmap below.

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

| Key | Action |
|---|---|
| `F5 / Ctrl+Enter` | Run statement |
| `F9` | Cancel run |
| `F6` | Choose connection |
| `Ctrl+T` | New console |
| `Ctrl+W` | Close tab |
| `Ctrl+PgDn` | Next tab |
| `Ctrl+PgUp` | Previous tab |
| `Ctrl+S` | Save |
| `Ctrl+Q` | Quit |
| `Ctrl+F` | Find in the editor |
| `Ctrl+H` | Find and replace in the editor |
| `F12 / ?` | Help |
| `F1 / Alt+1` | Files: show, focus, hide |
| `F2 / Alt+2` | Databases: show, focus, hide |
| `F3 / Alt+3` | Result: show, focus, hide |
| `F4 / Alt+4` | Output: show, focus, hide |
| `F11 / Alt+m` | Editor fullscreen |
| `Tab / Shift+Tab` | Cycle focus (outside editor) |
| `Alt+←→↑↓` | Move focus |
| `Esc` | Back to editor |

`F1`–`F4` (or `Alt+1`–`Alt+4`) show and focus a hidden panel, focus a visible one, and
hide the panel when it already has focus. Result and Output share the bottom dock.

Panel-local keys (also listed in the help, `F12`):

- **Files:** `a` new file, `A` new directory, `r` rename, `d` delete, `Enter`/`→` open or
  expand, `←` collapse.
- **Databases:** `a` add connection, `e` edit, `d` delete, `R` reload; `Enter` expands a node.
- **Result:** `[` / `]` previous / next result tab (a multi-statement run shows one
  tab per statement that returned rows or failed).
- **Output:** `f` cycles the filter (all, current tab, the tab's connection), `/` searches the history, `Enter` reopen the entry.

The find bar opens at the bottom of the editor (a single-line selection becomes the
query): `Enter`/`↓` next match, `↑` previous, `Tab` switches to the replacement
(`Enter` there replaces the current match), `Alt+A` replaces all (one undo step),
`Alt+C` / `Alt+W` / `Alt+R` toggle case, whole word and regex (with regex on, `$1` and
`${name}` in the replacement expand to groups), `Esc` closes it.

The Output records a large `SELECT` at its first page as `500+ rows` (like DataGrip)
and updates that entry when the query ends: the final count once all pages have been
loaded (scroll to the end, e.g. with `Ctrl+End`), the error if a later page fails, or
the rows loaded so far (still with `+`) when you stop it. The entry keeps the time to
the first page.

### Known limitations

- Statements are split on `;` and blank lines without a full SQL parser, so a
  `CREATE TRIGGER ... BEGIN ...; END` body (or any statement containing `;` or a blank
  line) is split into broken pieces.
- When a selection runs several statements, a `SELECT` that is not the last one stops
  after its first page of 500 rows (recorded as `500+ rows`) so the statements after
  it are not held up; run it on its own to page through all of its rows. Writes with
  `RETURNING` always run to completion.
- Many terminals send `Ctrl+Backspace` as `Ctrl+H`, so it opens find and replace.

### Language

The interface is available in English and Brazilian Portuguese. The language is picked
from `language = "en"` or `"pt-BR"` in `config.toml`; without it, `LANG`/`LC_ALL`
starting with `pt` selects Portuguese, anything else English.

### Files and data

| Path | Contents |
|---|---|
| `~/.config/databasetui/config.toml` | settings (e.g. `language`) |
| `~/.config/databasetui/connections.toml` | saved connections (never contains passwords) |
| `~/.local/share/databasetui/workspace/` | your SQL files |
| `~/.local/share/databasetui/history.sqlite` | execution history (mode 0600, last 5,000 entries) |

Set `DATABASETUI_HOME=<dir>` to use `<dir>/config` and `<dir>/data` instead.

## Roadmap

Details in [docs/superpowers/plans/2026-11-28-roadmap.md](docs/superpowers/plans/2026-11-28-roadmap.md).

| Milestone | Goal |
|---|---|
| M1 | Foundation and end-to-end SQLite: panels, editor tabs, run the statement under the cursor, paged result grid, history |
| M2 | Editor and result productivity: copy/export, search/replace, command palette, session restore |
| M3 | Vim mode |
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
