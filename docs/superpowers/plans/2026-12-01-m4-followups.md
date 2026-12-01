# M4 follow-ups (carry into later milestones)

These items came out of the M4 task reviews and the manual verification against the Docker servers. None of them blocks M4. Known limitations that users can see are documented in the README ("Known limitations") and are not repeated here. Line numbers are hints as of the end of M4.

## First
- **sqlx `reset()`** swallows a deferred foreign-key or commit error after an early break, reporting `Done { 0 }` (SQLite). Found in Task 4; a statement that failed is reported as a success, so fix it before the rest of this list.

## Connecting
- ~~**A connecting tab cannot be cancelled.** Design §6.4 says `Esc`/`F9` on a tab that is still connecting abandons the attempt. `db::worker::run_worker` awaits `open()` without reading its command channel, so the `Cancel` that `F9` sends waits in the channel and the tab stays `▶` until the connect finishes or times out (10 s by default). Race the connect against `Cancel`/`Close` from the channel (keeping any queued `Execute`) and report the abandoned attempt like `ConnectAborted`. Found in the manual verification.~~ **Resolved** in the final M4 review fixes: the worker races the connect against its commands (`Cancel`, `Close` or dropped handles give up with `ConnectFailed(Cancelled)`, recorded as cancelled with `ConnectAborted`; other commands wait for the session).
- **History of runs replaced while connecting.** Several `F5`s while a tab is still connecting keep only the latest run (the earlier ones never reach the server), but the replaced runs leave no history entry when the connect then succeeds (they do when it fails), and they sit in `stale` until `MAX_STALE` drops them. Spec §7.13 wants one line per execution. Fix: on `Started { run_id }`, record every older never-started run of the tab as cancelled and drop it from `stale`.
- **`Esc` on a connecting tab.** Design §6.4 says `Esc`/`F9`; only `F9` abandons the attempt (`Esc` in the editor keeps its editing meaning). Decide whether `Esc` should also do it, or update the design.
- **F9 during a drain with a new run queued.** The first `F9` goes to `cancel_run` (absorbed by the worker, which re-sends `Draining`), so only a second `F9` asks; it also marks the queued run `cancel_requested`, so a multi-statement run leaves the screen after its first statement while the worker keeps executing it. Safe (nothing aborts without confirmation) but confusing.
- `connect_failed` does not reset `use_pending` when a `UseDatabase` was sent while connecting and the attempt failed or was abandoned.
- **libpq environment.** `LIBPQ_ENV` in `main.rs` does not remove `PGSERVICE`, `PGCONNECT_TIMEOUT`, `PGTARGETSESSIONATTRS` and `PGSYSCONFDIR`; check which of them sqlx reads.
- **Password dialog.** The cursor is not kept visible past about 56 characters. After a password prompt, the export restart uses the active tab's current result instead of the one captured when the export started.
- **Database picker.** Picking a database from the picker leaves the connection's home metadata worker connected. Upgrading an old session drops the database of a file binding.
- ~~`unreachable!` in `app/connect.rs` (~107) guards a match done just above.~~ **Resolved** in the final M4 review fixes (the form is taken first and put back when no password is asked).

## Secrets
- A keyring store that timed out can still land after the connection's password was forgotten (keyring already switched off), leaving a stale entry. The password is forgotten even when writing `connections.toml` failed.
- `verify_then_store` keeps its marker copy after a delete or a non-password failure (functionally inert).

## Drivers
- `changes()` returns 0 when `lock_handle` fails; `classify` runs twice per statement.
- PostgreSQL: `text_value` turns non-hex or odd-length `bytea` text into literal bytes instead of `Value::Other`; the fixed savepoint name `dbtui_meta`; partition-inherited foreign keys are hidden; `ColumnInfo` has no column defaults; a `COPY` whose table is named `stdin` is refused (fails safe).
- **Deduplicate the network drivers.** `connect_error`, `end_tx`, the side-connection cancel closure and `meta_err` are nearly identical in `postgres.rs` and `mysql.rs`; move them into `net.rs`.
- `ServerVersion.numeric` is a public field; MariaDB's `5.5.5-` handshake prefix handling has no test of its own.
- `db::testing` (the fake driver for app tests) ships in the release binary; move it behind a cargo feature (M8).

## Transactions and output
- A paged query that fails after its first page loses its error position in the history.
- Vim visual-block runs compute the statement offset of the first line only.
- `failure_status` copies the buffer text to build the status line.
- The production confirmation estimates the dialog height without accounting for wide (CJK) text.
- **Result title while running.** A statement that has not sent its columns yet (for example `select pg_sleep(30)` on PostgreSQL, whose text protocol sends the row description with the result) shows the Result title `Done` with an empty body while it runs. Show a running state instead (`ui/result_panel.rs`, `title`). Found in the manual verification.
- **Output with long errors.** A long error message squeezes the SQL column of an Output entry down to `…` (for example a lost connection). Give the SQL a minimum width or truncate the error first.

## Tests to add
- Network drivers: the failed manual-mode auto-ROLLBACK branch (PostgreSQL) and the `Unknown` metadata branch.
- App: "editor changed while the production dialog was open → asks again".
- `tests/common/fake_session.rs`: the `Notify` stray-permit case (tests only).
