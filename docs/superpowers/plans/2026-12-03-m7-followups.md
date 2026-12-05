# M7 follow-ups (carry into later milestones)

These items came out of the M7 task reviews (EXPLAIN and SQL formatting) and the manual verification against the Docker servers. None of them blocks M7. Known limitations that users can see are documented in the README ("Known limitations") and are not repeated here. Line numbers are hints as of the end of M7.

**The review notes of Tasks 1–8 may be missing.** The controller's ledger for those tasks was lost when the working container was reset, and their per-task reports are gone; what is listed under "Plan, EXPLAIN and the worker" for Tasks 1–7 was rebuilt from the commit messages (`git log e198ce7..f930e5d`) only. Anything a review of Tasks 1–8 left as a deferred minor, besides what is listed here, was not carried over. The ledger and the reports of Tasks 9–14 were available.

## Found in the manual verification
- **MySQL real rows can be fractions** (`1 / 0.98` for a lookup that found a row in 63 of 64 loops): it is the server's average per loop, shown as it comes. Round it, or show it with the loops. **Closed in M8 as a decision:** the fractions stay (they are the server's own numbers) and the README says so.

## Plan, EXPLAIN and the worker
- **Tasks 1–8 reviews.** See the note above: items may be missing.
- **PostgreSQL: superseding a running ANALYZE inside an open transaction warns too much.** A new run while an `Alt+E` is running in a tab with an open transaction raises the `RerunAbortsTx` warning, but cancelling the ANALYZE only rolls back to the `dbtui_explain` savepoint: the user's transaction survives. The warning is overly cautious; it could skip explains. **Resolved in M8** (714392d, with da1919f and 166933f): a run over a running EXPLAIN no longer asks, and a cancel is never sent while the savepoint is being set up or undone (`net::SendGate`).
- Plan tab, raw text: `scroll_raw` clamps the horizontal scroll to the longest line minus one instead of the longest line minus the panel width (the draw clamps it again every frame, so nothing shows). **Resolved in M8** (714392d).
- No end-to-end test sends `h` / `l` in raw mode (the unit tests and the dispatch tests cover it). **Resolved in M8** (714392d: `plan_flow::raw_h_and_l`).
- `<Space>E` on a statement that writes (the `ConfirmAnalyze` dialog through vim) has no test; `leader_explain` covers the read-only case. **Resolved in M8** (714392d: `vim_flow::leader_explain_analyze_write_confirms`).
- The history stores an explain as `explain`; a binary older than M7 reads it as `other`.

## Formatter
- **Unsupported statements and the guard.** There is no parser: a `CREATE TRIGGER … BEGIN … END` body is kept verbatim, but a blank line between the header and the `BEGIN` still splits the body (the unsupported pieces stay verbatim and the supported statements inside it are formatted). A real parser is a milestone of its own.
- **Words that are not lexer keywords keep their case:** **Resolved in M8** (5870b36): `format::phrases` recases keyword phrases (`WITH/WITHOUT/AT TIME ZONE`, `LOCK IN SHARE MODE`, frame bounds, `NULLS FIRST`, `IS [NOT] DISTINCT FROM`, `TRUE`/`FALSE`) as a unit; words outside a phrase still keep their case. Original item: `TIME`, `LOCK`, `MODE`, `TRUE`, `ANY` and the like, so `timestamp WITH time ZONE` and `lock IN SHARE mode` happen. They are common names, and the completion analyzer treats lexer keywords as clause words, so adding them is a product call (and needs a name-position rule).
- **Resolved in M8** (5870b36: `sql::keywords::is_reserved`; the analyzer reads a non-reserved keyword as a name in column positions). **The new lexer keywords** (`DUPLICATE`, `FETCH`, `LOCKED`, `NEXT`, `NOWAIT`, `ONLY`, `SHARE`, `SKIP`, `WITHIN`, `ZONE`, `CUBE`, `CURRENT`, `GROUPING`, `ROLLUP`, `SEPARATOR`, `SETS`) make a select-item column with one of those names break the completion analyzer's derivation (the chain turns `Broken`), as `first`, `key` and `rows` already do. Fix: let the analyzer accept non-reserved keywords as names.
- `KEY` as a column name is uppercased (`kv (KEY, value)` in SQLite), `against(` and `` `email`(`email`) `` come out glued, `seq (n)` in a `WITH` becomes `seq(n)`, `current ROW` keeps `current`. The guard accepts all of them; they are spacing and case rules to refine. **Partly resolved in M8** (5870b36, d8bf4c6): `KEY` and every non-reserved keyword in a column position keep their case; the spacing cases remain open.
- `SELECT_MODIFIERS` is not gated by dialect (cosmetic).
- A stray `;;` formats as `SELECT 1; ;`. **Resolved in M8** (5870b36): it formats as `SELECT 1;;` and keeps the blank line before the next statement.
- At `max_line_length` 40 a short call can break because of the text that follows it (`numeric(\n 12,\n 2\n) NOT NULL`), which is Wadler's lookahead; a window frame line (`ROWS BETWEEN … AND …`) has no break point and stays wide; a leading-comma list with comments can leave a lone comma line; a parenthesized first operand puts `)` at a line start before an indented `AND` (it follows the spec).
- Deep nesting is quadratic because of the indentation of the output (3,000 levels take about 210 ms). Inherent; nobody writes that.
- `src/format/structure.rs` has one over-long doc line.
- `lines_between_statements` above 2 is clamped by the formatter; the range check is the configuration's (an out-of-range value gives the warning and the default, as in the other sections).

## Token cache and lexer
- `LexState::Dollar { tag: Box<str> }` allocates when a state is cloned, once per cached line inside a long dollar-quoted body. Intern the tag if a profile asks for it.
- The find bar's refresh still calls `Buffer::text()` while the bar is open and the buffer or the query changed; so does the search fallback of `error_cursor` (after an edit, on a worker event). Whole-buffer by nature.
- `analyze_at` (completion) copies the whole window when the statement is the whole file (an unclosed string), as before.
- The rustdoc of `TokenCache::segments_around` should mention that removing a selection can form an opener (`-X-` → `--`).
- `editor_bench` times the open and the undo of `$q$`, not the redo.

## Vim
- `format_operator_ranges` checks that the cursor stays only for `=G` and `=gg`; the other forms are covered by the range assertions.
- `Operator::Format` has two arms in `vim/ops.rs` (`:131`, `:190`) that cannot be reached (`apply_operator` and `apply_visual` return first); they exist for the exhaustive match.
- `3==` on the last line fails, as `3dd` does there.

## Formatting in the app
- `Action::Format` has global scope, like `Run` and `Explain`: `Ctrl+Alt+L` with the Files panel focused formats the editor tab without a word. **Resolved in M8** (b1a868c): the status says `formatted: <tab>`. Still open: `FormattedSkipped` does not name the tab when asked from a panel (see the M8 follow-ups).
