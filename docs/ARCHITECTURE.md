# Architecture

This is a short overview. The full design lives in
[`docs/superpowers/specs/2026-11-28-databasetui-design.md`](superpowers/specs/2026-11-28-databasetui-design.md);
section numbers below refer to it.

## Modules (spec §7.2)

| Module | Responsibility |
|---|---|
| `app` | The `App` state machine: tabs, layout and focus, the action table (`app::keys`, the source of dispatch, help, palette and status bar), running statements, result tabs (`app::results`), the history writer task, session restore and the persistence task (`app::persist`), drawing |
| `ui` | Panel widgets and their navigation (Files, Databases tree, Result grid, Output, tabs bar, status bar, find bar, panel input line), modals (including the command palette, the copy/export dialogs and the text viewer), theme |
| `editor` | Rope buffer, cursor, selection, undo/redo, the standard keymap (`editor::keymap`), the highlighted view, find/replace (`editor::search`, regex-based; `editor::find`, the find bar state) and `.editorconfig` rules (`editor::editorconfig`) |
| `fuzzy` | Fuzzy matching and accent/case folding (`fuzzy::fold`), used by the command palette and the Output search |
| `clipboard` | Internal clipboard, OSC 52 sequences (1,000,000 base64 byte cap) and the `arboard` system clipboard on its own thread |
| `sql` | Tolerant lexer (highlighting), statement splitting, "statement under the cursor", classification |
| `db` | `Driver`/`Session` traits, neutral types, the per-tab session worker (`db::worker`), one file per driver |
| `metadata` | Client-side metadata cache per connection (schemas, tables, columns, keys) |
| `result` | Paged result set, the result tabs of a run and grid cursor state |
| `export` | Result serializers (CSV, TSV, JSON, JSON Lines, Markdown, SQL INSERT, HTML, aligned text) and background file exports (`export::job`) |
| `output` | Execution history: the `history.sqlite` store and the Output panel state |
| `session` | Shape of `session.toml` (open tabs, connections, cursors, panels), loading and serializing it |
| `workspace` | Sandboxed SQL folder: listing and file I/O |
| `config` | Saved connections, `config.toml` settings (`config::settings`) and the file-to-connection index (`config::file_connections`) |
| `paths` | Config, data and workspace directories (`DATABASETUI_HOME` override), user-typed paths |
| `i18n` | Locales (`en`, `pt-BR`) and message lookup |

## Actions and key bindings

`app::keys` holds one `Action` enum (everything a shortcut can do) and one `BINDINGS`
table: `Binding { action, chords, scope, keymaps }` with scopes `Global`, `OutsideEditor`
and `Panel(Files | Databases | Result | Output)`, and `keymaps` either `Both` or
`StandardOnly` (`Esc` back to the editor is standard-only: with vim it cancels what is
pending in the panel). A key matches when the key code matches (letters ignoring case
only with `Ctrl`/`Alt`) and the `CONTROL` and `ALT` bits are equal; `SHIFT` is ignored.
`action_for` resolves a key for the current focus and keymap (`KeyContext`),
`App::dispatch` handles the action, and the help dialog, the status-bar hint and the
command palette read the same table (`Action::title`, `keys_label`). A panel action run
from the palette shows and focuses its panel and acts on its selection.

Keys reach the app in this order: an open modal; the input line of the focused panel
while it is being edited (`ui::input_line::LineInput`: the Output search); the editor's
find bar; the vim command line while open; the action table; then the vim engine (editor)
or the navigation layer (panels). `app::nav` turns keys into `Nav` moves (`NavKeys`,
listed for the help and the README in `NAV_HELP`), and each panel applies them with its
own `nav` (`FilesPanelState`, `DbTree`, `GridState`, `OutputPanelState`). Leaving a panel
ends the editing of its input line and keeps the text.

To add a shortcut: add an `Action` variant (and to `Action::ALL` and `Action::title`), add
a `Binding`, handle it in `dispatch`, and update the README tables
(`tests/readme_shortcuts*.rs` fail when they drift from the table and `NAV_HELP`).

## Persistence flow

- `session.toml`: the app builds a `SessionFile` snapshot of its state and `app::persist`
  writes it from a background task every 5 seconds when it changed, and once more on
  quit before the terminal is restored. On startup it is loaded and the tabs, their
  connections, cursors and panels are rebuilt; missing files drop their tab with a
  warning, and a corrupt file is renamed to `session.toml.bak`.
- Drafts: the same task writes `drafts/<tab key>.sql` for each dirty tab whose text
  changed since its last draft. Saving or closing a tab deletes its draft, a confirmed
  quit deletes all of them, and a crash leaves them for the next startup, which applies a
  draft to the restored tab with the same key (one undo step, the tab dirty) or opens an
  orphan as a console.
- Single instance: `App::new` takes an advisory lock (`File::try_lock`) on
  `<data_dir>/instance.lock` and holds it while the app lives. When another instance
  holds it, this one starts no persistence task, restores no session, recovers no drafts
  and shows a warning; its quit confirmation then lists dirty consoles.
- Every editor tab has a stable `EditorTab.key`, stored in the session, the drafts and
  the history, so the Output can filter by tab across restarts.
- `file-connections.toml` (`config::file_connections`) maps a workspace-relative path to
  its connection; Files rename/delete keep it current. Small user-triggered writes
  (connections, this index, saving a file) stay synchronous; periodic writes and exports
  never run on the UI thread.
- State files are mode 0600 and the drafts directory 0700; an unreadable or corrupt state
  file never stops the app and is never overwritten without keeping a copy.

Further modules (vim keymap, `format`, `plan`, `completion`, `ssh`) arrive in
later milestones.

## Concurrency model (spec §7.3)

- The main thread runs the UI loop: it drains one `std::sync::mpsc` channel of
  `AppEvent`s (terminal input from a dedicated input thread, worker events, history
  updates, ticks), updates the `App` and draws. It never performs database or network
  I/O and never blocks on a worker.
- Each session (an editor tab bound to a connection) is a tokio task, the session
  worker in `db::worker`. It receives `SessionCommand`s (`Execute`, `FetchMore`,
  `Cancel`, `LoadMetadata`, `Close`) and reports `SessionEvent`s (`Connected` /
  `ConnectFailed`, then per statement `Started`, `Columns`, `Rows`, and `Done` or
  `Failed`; `Metadata` answers). The full event protocol (paging by 500 rows, which
  statement waits for `FetchMore`, what a cancelled or superseded statement reports)
  is documented at the top of [`src/db/worker.rs`](../src/db/worker.rs).
- Every tab owns its own physical connection, so transactions and session variables
  never leak between tabs. The Databases tree uses separate per-connection workers
  for metadata.
- Execution history is written by its own tokio task (`app::history`), fed over a
  channel, so a slow disk never stalls the UI.
- File exports run off the UI thread (`export::job`): loaded rows are written by a
  `spawn_blocking` task; "export all" runs the statement again on an extra physical
  connection and streams its rows to a blocking writer. Both write a `.{name}.part`
  file next to the destination and rename it at the end; errors and cancellation
  remove it.
- Cancellation uses each database's native mechanism (for SQLite,
  `sqlite3_interrupt`, repeated until the statement returns), not just dropping the
  future.

## Driver trait (spec §7.4)

Drivers sit behind a common interface, which also allows ADBC/ODBC drivers later:

```rust
#[async_trait]
pub trait Driver: Send + Sync {
    fn kind(&self) -> DriverKind;
    async fn connect(&self, cfg: &ConnectionConfig) -> Result<Box<dyn Session>>;
}

#[async_trait]
pub trait Session: Send {
    async fn execute(&mut self, sql: &str, sink: RowSink) -> Result<ExecSummary>;
    fn cancel_handle(&self) -> CancelHandle;
    async fn list_tables(&mut self, schema: &str) -> Result<Vec<TableInfo>>;
    // ... see the spec for the complete list
}
```

Values arrive as a neutral `Value` type; unmapped database types become text and never
make a query fail.
