# Architecture

This is a short overview. The full design lives in
[`docs/superpowers/specs/2026-11-28-databasetui-design.md`](superpowers/specs/2026-11-28-databasetui-design.md);
section numbers below refer to it.

## Modules (spec §7.2)

| Module | Responsibility |
|---|---|
| `app` | Global state, event loop, actions, focus |
| `ui` | Layout, panels, modals, theme |
| `editor` | Text buffer, cursor, selection, undo/redo, highlighting |
| `keymap` | Standard and vim key schemes |
| `output` | Execution history (Output panel and persistence) |
| `db` | `Driver`/`Session` traits, neutral types, one file per driver |
| `workspace` | File explorer and file I/O |
| `config` | Connections, preferences |
| `paths` | Config, data and workspace directories (`DATABASETUI_HOME` override) |
| `i18n` | Locales (`en`, `pt-BR`) and message lookup |

Further modules (`format`, `plan`, `completion`, `ssh`, `export`) arrive in later milestones.

## Concurrency model (spec §7.3)

- The main thread runs the UI loop: it reads terminal events, dispatches actions and
  draws. It never performs database or network I/O.
- Each session (an editor tab bound to a connection) is a tokio task that receives
  commands (`Execute`, `Cancel`, `FetchMore`, `LoadMetadata`, ...) over one channel
  and sends events (`Rows`, `Done`, `Error`, ...) over another.
- Every tab owns its own physical connection, so transactions and session variables
  never leak between tabs.
- Cancellation uses each database's native mechanism, not just dropping the future.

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
