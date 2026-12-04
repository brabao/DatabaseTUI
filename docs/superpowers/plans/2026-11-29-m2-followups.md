# M2 follow-ups (carry into later milestones)

These items came out of the M2 task reviews and the final whole-branch review. None of them blocks M2. Items fixed during M2 (duplicate palette titles, text viewer performance, find-bar clipboard keys, startup messages, stale drafts after a persist error, the stuck `▶` after `F9`, `cargo doc` warnings, "export all" connection, single-instance lock) are not listed. Line numbers are hints as of the end of M2.

## Robustness
- **Instance lock window.** The lock on `<data_dir>/instance.lock` is released when `App::shutdown` returns, while the final session write and `ClearDrafts` may still be landing (up to the 1 s shutdown grace). A second instance started in that window can read a stale session or adopt drafts that are about to be deleted. Hold the lock in the persist task until it ends (or return it from `shutdown` and drop it in `main` after the grace wait).
- **Cancelled runs in `stale`.** A run ended by `F9` at a write that completed anyway stays in `EditorTab::stale` until it is evicted (`MAX_STALE`). Harmless, but it takes a slot.
- **Evicted runs.** The late `Done`/`Failed` of a run evicted by `MAX_STALE` is ignored after the run was recorded as cancelled.
- **History cap.** Updating an entry that `HISTORY_CAP` already pruned reports a spurious "history unavailable" and hides later real write errors (`app/history.rs`, `output.rs`).
- **Exports.** Connect is not cancellable (matters for M4 network drivers). A panicking export task is reported as cancelled, or not at all, which leaves a stuck export entry. **Resolved in M4:** "export all" connects through `db::open_session` (password dialog and timeout), shows `Connecting…` and `Esc` cancels it; a panicking export task is reported as an error. Still open: a `.part` file left by a crash blocks exporting to that file until it is removed (the message shows its path). A loaded-rows export clones the rows on the UI thread. The export path field scrolling for long paths is resolved in M4 (fields show the end of a long value on one line).
- **Clipboard.** A paste is lost if the clipboard thread panics. There is a small ordering race on the first OSC 52 fallback after a backend failure. `system_available` is false on Windows (out of scope for v1).
- **Session and drafts.** Draft write failures are reported with the session message. Unreadable drafts are skipped silently. The whole session (console text included) is serialized every 5 s on the UI thread, which gets noticeable with multi-MB consoles. `SessionError` texts are English inside translated warnings.
- **File connections.** A stale `.tmp` remains if the rename fails. Bindings of files deleted outside the app stay in the index. Picking the same connection again rewrites the file.

## UX
- **Output search** keeps editing after focus leaves the panel. AltGr characters (reported as Ctrl+Alt) cannot be typed into it. An empty filtered list shows "no queries executed yet". A tab filter stays after its tab is closed. **Resolved in M3** except the tab filter: the search is a `LineInput` that stops editing when the focus leaves, types AltGr characters, and an empty filtered list says nothing matches.
- **Find bar**: the search origin is not updated after replace or undo; toggling an option moves the cursor back to the origin; `Ctrl+C` with the bar open copies the field, not the match (intentional, documented). **Resolved in M3:** the origin follows a replace and an undo/redo, and toggling an option keeps the current match.
- **Grid copy**: `Y` opens the dialog with no result; the selection anchor survives a new result; any exporter error during a copy is reported as "too large". **Resolved in M3** except the exporter error: `Y` without a result says there is nothing to copy, and a new result drops the anchor.
- **Editor**: `insert_tab` counts char columns, not display columns, after a literal tab or a wide character. **Resolved in M3.**
- **Palette**: the window with more than 12 matches is untested; long titles can wrap. **Resolved in M3** except the long titles: a test covers the window past 12 matches.

## Tests to add
- History: partial `Append` → `Rows([], complete)` → `Done`, and a cut-short non-final query, as deterministic unit tests.
- Result tabs: `fail()` activation, the in-run R16 guard at the app level, and checking the tab index on `Done`/`Columns`/`Rows`.
- Export formats: HTML escaping of `& < > '`, `NULL` in aligned text, right alignment of `Float`/`Decimal`, full-string assertions for MySQL/Postgres SQL.
- Editor: ~~tab rendering combined with wide characters, highlights and horizontal scroll;~~ ~~console defaults from `config.toml`; editorconfig re-resolved on Save As;~~ the session backup-failed path. **Resolved in M7** except the backup-failed path: `view::uses_cache_tokens` covers the highlights (the part of the tab, wide character and horizontal scroll item that concerns them), `console_uses_config_defaults` the console defaults and `save_as_resolves_editorconfig_again` the Save As rules. Still open: the session backup-failed path, and the tab and wide-character rendering together with horizontal scroll.
- Clipboard: the thread with a fake backend.
- Smaller gaps: distinct `console-N` titles for two detached tabs; the help rows for `Tab`/`Shift+Tab`.

## Housekeeping
- The picker and help scroll math is duplicated in `ui/modal.rs`.
- The help groups `Alt+←→↑↓` using a heuristic based on the `Alt+` label prefix. **Resolved in M3:** the help groups actions by `Action::help_title`.
- `arboard` adds duplicate crate versions (`hashbrown`, `foldhash`); `cargo deny` only warns.
