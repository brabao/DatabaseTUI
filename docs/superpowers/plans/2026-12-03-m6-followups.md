# M6 follow-ups (carry into later milestones)

These items came out of the M6 task reviews (autocomplete and snippets) and the manual verification. None of them blocks M6. Known limitations that users can see are documented in the README ("Known limitations") and are not repeated here. Line numbers are hints as of the end of M6.

## Performance
- **Per-keystroke cost in the editor.** For every key that can open or refresh the list, the editor copies the whole buffer and re-tokenizes it to find the statement. Tokenize only a window around the cursor, or cache the statement split per buffer version. This is the M1 "Large files" item again, now with a visible cost.
- **Column-name index rebuild.** With 200,000 unique column names, building the `Catalog` column-name index takes 20–36 ms on the UI thread for every schema load (`tests/complete_bench.rs` prints it). Move it off the UI thread if it becomes noticeable.

## Tests
- **Flaky under load**, each seen once and passing on rerun:
  - `tests/worker.rs::single_cancel_without_retry_is_awaited`;
  - `app_flow::prompted_password_waits_for_a_working_connection`;
  - the `notify_one` pause timing in `dialogs_opened_behind_an_ssh_question_wait_for_it`.

## Completion
- **Join references are re-quoted** through `quote_ident`, so a PostgreSQL alias written unquoted in mixed case (`O`) is emitted as `"O"` and no longer matches what the user wrote. The analyzer should report whether the alias was quoted, or the clause should reuse the text verbatim.
- **Vim `.` and snippets.** `.` loses the snippet edit if a key other than `Esc` or `Ctrl+C` takes vim out of insert mode while a snippet session is live.
- **Table end words.** `TABLE_END_WORDS` in the context analyzer should include `OF` and `ESCAPE`.
