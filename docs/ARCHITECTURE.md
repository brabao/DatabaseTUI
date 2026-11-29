# Architecture

This is a short overview. The full design lives in
[`docs/superpowers/specs/2026-11-28-databasetui-design.md`](superpowers/specs/2026-11-28-databasetui-design.md);
section numbers below refer to it.

## Modules (spec §7.2)

| Module | Responsibility |
|---|---|
| `app` | The `App` state machine: tabs, layout and focus, global keys (`app::keys`, the source of the help and status bar), running statements, the history writer task, session restore and the persistence task (`app::persist`), drawing |
| `ui` | Panel widgets and their local key handling (Files, Databases tree, Result grid, Output, tabs bar, status bar), modals, theme |
| `editor` | Rope buffer, cursor, selection, undo/redo, the standard keymap (`editor::keymap`), the highlighted view and find/replace (`editor::search`, regex-based; `editor::find`, the find bar state) |
| `sql` | Tolerant lexer (highlighting), statement splitting, "statement under the cursor", classification |
| `db` | `Driver`/`Session` traits, neutral types, the per-tab session worker (`db::worker`), one file per driver |
| `metadata` | Client-side metadata cache per connection (schemas, tables, columns, keys) |
| `result` | Paged result set, the result tabs of a run and grid cursor state |
| `export` | Result serializers (CSV, TSV, JSON, JSON Lines, Markdown, SQL INSERT, HTML, aligned text) and background file exports (`export::job`) |
| `output` | Execution history: the `history.sqlite` store and the Output panel state |
| `session` | Shape of `session.toml` (open tabs, connections, cursors, panels), loading and serializing it |
| `workspace` | Sandboxed SQL folder: listing and file I/O |
| `config` | Saved connections (and, later, preferences) |
| `paths` | Config, data and workspace directories (`DATABASETUI_HOME` override), user-typed paths |
| `i18n` | Locales (`en`, `pt-BR`) and message lookup |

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
