# M6 follow-ups (carry into later milestones)

These items came out of the M6 task reviews (autocomplete and snippets) and the manual verification. None of them blocks M6. Known limitations that users can see are documented in the README ("Known limitations") and are not repeated here. Line numbers are hints as of the end of M6.

## Performance
~~- **Per-keystroke cost in the editor.** For every key that can open or refresh the list, the editor copies the whole buffer and re-tokenizes it to find the statement. Tokenize only a window around the cursor, or cache the statement split per buffer version. This is the M1 "Large files" item again, now with a visible cost.~~ **Resolved in M7:** completion copies only the statement's window (`TokenCache::segments_around`) and the per-line cache relexes only what changed; see the M1 "Large files" item.
- **Column-name index rebuild.** With 200,000 unique column names, building the `Catalog` column-name index takes 20–36 ms on the UI thread for every schema load (`tests/complete_bench.rs` prints it). Move it off the UI thread if it becomes noticeable.

## Completion
- **Vim `.` and snippets.** `.` loses the snippet edit if a key other than `Esc` or `Ctrl+C` takes vim out of insert mode while a snippet session is live.

## Metadata
- **SQLite hidden columns: kept on purpose.** FTS5 hidden columns can be queried, and filtering them only in `schema_columns` would make the tree flip between the two answers. Revisit only together with the tree's table detail.
- **PostgreSQL `partition_of` has no parent schema.** It holds only the parent table's name; today it is only read as `is_none()` (partitions are left out of the list). Add the schema before anything resolves the parent.
- **Tree detail after a DDL refresh.** The tree prefers the schema's Columns answer over a newer Table detail once a DDL refresh lands. Fix later by stamping both with their generation and keeping the newer.
