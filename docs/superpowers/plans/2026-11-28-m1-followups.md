# M1 follow-ups (carry into later milestones)

These items came out of the M1 task reviews and the final whole-branch review. None of them blocks M1. Each line names the milestone where it should be handled. Where a line says `<file>:<line>`, the line number is a hint as of the end of M1.

## Before / during M2
- **Output history accuracy (R13 edge cases).** A result of exactly 500 rows can be recorded as `500+`. A paged `… RETURNING` write is recorded with `rows = 500` instead of its real `rows_affected`. An error that happens after the first page is not recorded. Suggested model: record the entry at the first page, then update it with the final outcome. **Resolved in M2:** an entry is recorded at the first page and updated with its final outcome (count, error or stop).
- **Non-last statements (R16).** While a non-last statement is running and has already filled its first page, the tab shows no `▶` and `FetchMore` is still honoured. Fix by sending an "is last statement" hint to the app, or by ignoring `FetchMore` in FirstPage mode. **Resolved in M2:** the tab keeps `▶` while later statements run and `FetchMore` is ignored for a non-last query.
- **Grid data access.** `ResultSet.rows` and `ResultSet.columns` are `pub`, so code can push rows directly and bypass the column-width cache. Make them private before export (M2) starts touching result sets. **Resolved in M2:** `ResultSet.rows` and `.columns` are private (`columns()` and accessors).
- **Superseded runs.** Three small gaps: a race when the last rows of a page are still queued at the moment the run is superseded; synthesized durations include time spent idle; runs evicted by `MAX_STALE` are never recorded. **Partly resolved in M2:** the entry of a paged run discarded by a new run or a close is updated with the rows loaded so far; the race, the idle-time durations and `MAX_STALE` evictions remain open.
- **UX gaps.** The connection picker does not scroll. The connection form loses the typed values when the connection store is read-only. A tab detached from its file keeps the file's title. **Resolved in M2** (picker scroll, read-only form, detached title).
- **CI.** `cancel-in-progress` also cancels runs on pushes to `main`. Use `${{ github.event_name == 'pull_request' }}` instead. **Resolved in M2.**
- **Workspace writes.** No fsync on the parent directory after the atomic rename. **Resolved in M2.**

## M3 (vim)
- **Buffer.** Add an undo-group/transaction API (needed for `.` and visual-block insert) and restore the selection on undo. Also: PageUp/PageDown edge behaviour, `LineStart` on a whitespace-only line, and tests for `extend_selection_to` and `set_tab_width`. **Resolved in M3:** nestable undo groups (`Buffer::begin_group`/`end_group`, kept as one step across a save), undo restores the selection, the PageUp/PageDown and `LineStart` edges are fixed, and both tests exist.

## M4 (Postgres / MySQL / MariaDB)
- **Statement classification.** A data-modifying CTE under a SELECT (`WITH x AS (DELETE … RETURNING *) SELECT …`) classifies as Select. Fix this before the production confirmations and before the R16 first-page cut run against Postgres. **Resolved in M4:** `classify` looks at the main statement after `WITH`, and a data-modifying CTE counts as a write (history, R16 cut, production checks).
- **Cancellation per driver.** Retrying every 50 ms is right for `sqlite3_interrupt`. It is wrong for MySQL `KILL QUERY` (which opens a new connection) and for the Postgres cancel request. Tie each cancel to a statement generation. **Resolved in M4:** a `CancelHandle` belongs to one statement generation; network drivers send one `pg_cancel_backend` / `KILL QUERY` per request on a side connection, the worker awaits it before the next statement, and only SQLite keeps the 50 ms retry.
- **Metadata keys.** Key `MetadataRequest` and `MetadataCache` by (connection, database). **Resolved in M4** (`MetaKey`, also used by the tree nodes and the metadata workers).
- **Error positions.** Store each statement's byte offset in `PendingStatement` so database error positions can move the editor cursor. **Resolved in M4:** `Started` carries the offset, `Failed` the error position, the history stores both and the Output's "go to the error" moves the cursor.
- **Transactions on exit.** Closing a tab or quitting must be transaction-aware (spec §7.16). **Resolved in M4:** closing, quitting, switching connection or database, editing or deleting the connection and switching the mode ask to commit or roll back (`Modal::TxClose`); `:q!` rolls back.
- **Lexer.** Postgres `E''` strings, nested comments, and the cost of scanning dollar-quote tags. **Resolved in M4** (dollar-quote tags scanned in linear time).
- **Driver gaps.**
  - When an empty result set is re-prepared, errors are swallowed. **Resolved in M4.**
  - Hidden and generated columns are missing from the metadata (use `table_xinfo`). **Resolved in M4.**
  - The `schema` argument is ignored. **Resolved in M4** (attached databases are schemas).
  - A closed sink is reported as `Cancelled`. **Resolved in M4:** the statement stops and the worker reports what really happened.
  - A committed `INSERT … RETURNING` that is cancelled during row delivery is reported as `Cancelled`. **Resolved in M4:** it is reported as `Done`.
- **Worker panics.** The worker's `JoinHandle` is discarded, so a panic leaves the tab `running` forever. Surface it to the UI. **Resolved in M4:** a watcher task reports `WorkerDied`; the tab stops running, the Output records the error and the next run starts a new session.

## M6 (autocomplete)
~~- **Stale metadata.** Add a generation counter to `MetadataCache` so replies that arrive after a reload are dropped.~~ **Resolved in M6:** every `MetaKey` has a generation that travels in `LoadMetadata` and `Metadata`; `MetadataCache::apply` drops an older answer.
~~- **Foreign keys to an implicit primary key** (SQLite `REFERENCES t`) show an empty target column. Resolve the parent table's primary key.~~ **Resolved in M6:** the SQLite driver resolves the parent table's primary key (a parent without one gives `rowid`).

## M8 (polish)
- **Actions.** Introduce an `Action` enum and a single binding table. Today `GLOBAL_KEYS` (labels) and `App::global_key` (dispatch) are two sources of truth. Do this before the command palette (M2) and key remapping. **Resolved in M2:** `Action` enum and `BINDINGS` table in `app::keys` (the Files and Databases panels still keep their keys in the widgets, listed in `PANEL_KEYS`; that migration is planned for M3). **Resolved in M3:** the Files and Databases keys are actions in `BINDINGS` and `PANEL_KEYS` is gone.
- **Unicode.** Combining marks are dropped in the editor (this affects pt-BR text pasted in NFD form). Bidi and format characters are not sanitized. `fit` is wrong for ZWJ/VS16 emoji. **Resolved in M8 (drawing only)** in 6d42117 and b73d3ca: combining marks are drawn with their letter and every invisible format character (bidi, ZWJ, BOM, ...) is drawn as a dim `·`; the cursor stays per char and ZWJ emoji keep their limits, documented in the README; the result grid, popup, status bar and plan view still show raw invisible characters (see the M8 follow-ups).
~~- **Large files.** The editor re-tokenizes the whole text on every keystroke, and `statement_at` scans the whole buffer.~~ **Resolved in M7:** `editor::tokens::TokenCache` keeps the tokens per line and lexes again only from the first changed line; the highlighting, `statement_at` and the completion window read it. A key in a 10,000-line (1 MB) file takes about 60 microseconds (`tests/editor_bench.rs`).
- **Smaller items.**
  - The tabs bar has no overflow indicator. **Resolved in M8:** `‹` and `›` markers, clickable (6401c6d).
  - The `F12 / ?` label does not mention the editor caveat. **Resolved in M8:** every typing key of the outside-the-editor scope gets a `*` and a note in the help (b1a868c, b32e4e3).
  - A case-only rename fails on macOS. **Resolved in M8:** the rename goes through a temporary name (`<name>.dbtui-rename-<pid>`) and a failed way back names the temporary file (b1a868c, b32e4e3); only exercised in tests, not on macOS (see the M8 follow-ups).
  - The README paths are Linux-only. **Resolved in M8** (the final M8 docs commit): the "Files and data" section gives the macOS and Windows folders.
  - Edge cases in `demo-db.sh`.
