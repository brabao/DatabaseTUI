# AI Spotlight and Re-recorded Demos Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Record a reproducible AI-agent demo (slow query → index advice → proof → your commit) through a local replay server, re-record every demo with the clickable buttons, and give the AI agent a spotlight section on the landing page.

**Architecture:** A `demo` cargo feature lets the recording binary point the Anthropic provider at `DATABASETUI_DEMO_AI_URL`; `demos/ai_replay.py` serves scripted model replies as Anthropic SSE, fills `{{placeholders}}` from the real tool results the app sends, and fails on a scenario mismatch. `scripts/demos.sh` builds with `--features demo`, and for a `# needs: ai` tape loads an extra seed, starts the replay server and drops the data afterwards. The landing renders the feature marked `spotlight` as a large section right after the hero.

**Tech Stack:** Rust (MSRV 1.94, reqwest, cargo features), Python 3 stdlib, VHS 0.12 + ttyd + ffmpeg, Docker Compose (`pg18`), Astro/Starlight (Node 22.18+), Playwright (site checks).

**Spec:** `docs/superpowers/specs/2026-12-07-site-ia-demos-design.md`

## Global Constraints

- The release binary must not gain any API redirect: all override code is under `#[cfg(feature = "demo")]`; `demo` is not in `default`.
- Env var name: `DATABASETUI_DEMO_AI_URL`. Recording key: `ANTHROPIC_API_KEY=demo-not-a-real-key` (ignored by the replay server).
- No invented numbers: the scenario JSON holds no literal timing or plan figure; figures in the agent's text come from `{{placeholders}}` filled from tool results.
- The AI scenario data (table `shop.order_events` and its index) exists only while `ai.tape` records; no other demo may show it.
- The replay server answers an unscripted or mismatching request with HTTP 400 and a clear `error` SSE/JSON body, so a recording fails visibly instead of hanging.
- Code, comments, commits, tapes and demo text in English; landing texts in en and pt-BR; facts on the landing come from `docs/*/guides/ai-agent.md`.
- No new UI text in the app (no new `i18n::Msg`).
- Generated media are committed: `docs/media/<name>.{gif,png}`, `site/public/media/<name>.{webm,mp4}`.
- Commit trailers:
  `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`
  `Claude-Session: https://claude.ai/code/session_013fGCjRMbz1vbdrbPBBcXi2`
- Push only to `claude/gifted-keller-i2cesd`; no PR; no force-push.

## Review Focus

1. The app retries a failed request (`MAX_RETRIES = 2`) → the replay server must not advance the script on a request it rejected; a rejected request stays rejected (test in Task 2).
2. The planner picks `Bitmap Heap Scan` / `Index Only Scan` instead of `Index Scan` after the index → the scenario's "after" expectation accepts any of them (pattern in Task 3).
3. A recording that fails halfway leaves `order_events` in `pg18` → the drop runs from the script's `cleanup` trap, not only after a successful tape (Task 4).
4. Streamed text with non-ASCII characters (`→`, `—`) split into chunks → chunking by characters, never bytes (test in Task 2).
5. The wall tile of the AI agent must land on the spotlight, and with reduced motion the spotlight video must not autoplay → `section#ai-agent` is the spotlight and its `<video>` uses the same `DemoVideo` component (Task 6; `check-landing` already asserts both).

---

### Task 1: `demo` feature with the API URL override

**Files:**
- Modify: `Cargo.toml` (`[features]`)
- Modify: `src/ai/provider.rs` (`DefaultProviders::make`, new helper + test)
- Modify: `.github/workflows/ci.yml` (clippy job)

**Interfaces:**
- Produces: `pub(crate) const DEMO_AI_URL_VAR: &str = "DATABASETUI_DEMO_AI_URL";` and `fn demo_base_url(value: Option<String>) -> Option<String>` in `src/ai/provider.rs`; with `demo` it returns a non-empty `value`, without it always `None`. `make` applies `AnthropicProvider::with_base_url` when it returns `Some`.

- [ ] **Step 1: Write the failing test** in `src/ai/provider.rs`'s test module:

```rust
#[test]
fn demo_url_only_with_the_demo_feature() {
    let got = demo_base_url(Some("http://127.0.0.1:9".into()));
    if cfg!(feature = "demo") {
        assert_eq!(got.as_deref(), Some("http://127.0.0.1:9"));
        assert_eq!(demo_base_url(Some(String::new())), None);
    } else {
        assert_eq!(got, None);
    }
    assert_eq!(demo_base_url(None), None);
}
```

- [ ] **Step 2: Run** `cargo test --lib demo_url_only_with_the_demo_feature` → FAIL (function missing).
- [ ] **Step 3: Implement.** `Cargo.toml`: `demo = []` with a comment ("recording binary of scripts/demos.sh: reads DATABASETUI_DEMO_AI_URL; never in release builds"). In `provider.rs`, `demo_base_url` has two `cfg` bodies; `make` reads `std::env::var(DEMO_AI_URL_VAR).ok()` only under `#[cfg(feature = "demo")]` (the release build must not read the variable at all).
- [ ] **Step 4: Run** `cargo test --lib demo_url_only_with_the_demo_feature` and `cargo test --lib --features demo demo_url_only_with_the_demo_feature` → both PASS.
- [ ] **Step 5:** In `ci.yml`'s clippy job add `- run: cargo clippy --all-targets --features demo -- -D warnings` after the existing clippy line. Run both clippy commands locally → clean.
- [ ] **Step 6: Commit** `feat: demo feature pointing the AI provider at a local server`.

### Task 2: Replay server

**Files:**
- Create: `demos/ai_replay.py`
- Create: `demos/ai_replay_test.py`
- Modify: `.github/workflows/ci.yml` (test job: `- run: python3 -m unittest discover -s demos -p '*_test.py'`)

**Interfaces:**
- Produces: CLI `python3 demos/ai_replay.py SCENARIO.json --port PORT [--log FILE]` serving `POST /v1/messages` on `127.0.0.1:PORT` until killed; prints `ready` on stdout once listening.
- Scenario format (JSON), the contract with Task 3 and any future real capture:

```json
{
  "chunk_delay_ms": 30,
  "replies": [
    {
      "expect": ["Seq Scan on order_events"],
      "capture": { "before_ms": "Execution Time: ([0-9.]+) ms" },
      "content": [
        { "type": "thinking", "text": "…" },
        { "type": "text", "text": "… {{before_ms}} ms …" },
        { "type": "tool_use", "name": "run_sql", "input": { "sql": "…" } }
      ]
    }
  ]
}
```

  - `replies[i]` answers the i-th **accepted** request. `expect` (optional): regexes that must all match the text of the `tool_result` blocks of the request's last user message; else 400. `capture` (optional): name → regex with one group, searched in the same text; values persist for later replies; a capture that does not match → 400. `{{name}}` in any text is replaced; an unknown name → 400.
  - `stop_reason` is `tool_use` when `content` has a `tool_use`, else `end_turn`. Tool-use ids are `toolu_demo_<n>`.
  - Event sequence per reply follows `src/ai/anthropic/fixtures/tool_use.sse` / `text.sse` / `thinking.sse`: `message_start`, per block `content_block_start` / deltas / `content_block_stop`, `message_delta` (stop_reason, usage), `message_stop`. Text and thinking stream in chunks of 3 characters (`str` slicing, never bytes) with `chunk_delay_ms` between; `tool_use` input is sent as one `input_json_delta`.
  - A rejected request (400) does not advance the script.

- [ ] **Step 1: Write the failing tests** in `demos/ai_replay_test.py` (`unittest`, server started on port 0 in a thread, requests with `urllib`, SSE parsed by a small helper):
  - `test_text_reply_streams_in_order` — event types equal `["message_start","content_block_start", …"content_block_stop","message_delta","message_stop"]`; concatenated `text_delta`s equal the scripted text.
  - `test_tool_use_reply` — `content_block_start` block `{"type":"tool_use","id":"toolu_demo_1","name":"run_sql"}`; `json.loads` of the `partial_json` equals the scripted input; `stop_reason == "tool_use"`.
  - `test_capture_fills_placeholders` — request whose last user message has a `tool_result` with `"Execution Time: 48.120 ms"`; reply text `"took {{before_ms}} ms"` streams as `"took 48.120 ms"`.
  - `test_expect_mismatch_is_400_and_does_not_advance` — first request without `Seq Scan` → 400; a second, matching request → 200 with `replies[0]`.
  - `test_beyond_the_script_is_400`.
  - `test_unicode_chunks` — text `"48 ms → 0.4 ms — done"` streams back intact.
- [ ] **Step 2: Run** `python3 -m unittest discover -s demos -p '*_test.py'` → FAIL (module missing).
- [ ] **Step 3: Implement** `demos/ai_replay.py` with `http.server.ThreadingHTTPServer`; a `Replay` class holding scenario, position and captures, importable by the test (`serve(scenario, port) -> server`). Module docstring explains the format and how a real capture would be converted (literal figures replaced by `capture` + `{{…}}`).
- [ ] **Step 4: Run** the unittest command → PASS.
- [ ] **Step 5: Commit** `feat(demos): replay server for the AI demo`. (The app's own parser meets the server end to end in Task 4's recording.)

### Task 3: Recording environment, AI data and scenario

**Files:**
- Create: `demos/seed/ai.sql`, `demos/seed/ai-drop.sql`
- Create: `demos/ai/index-advice.json`

**Interfaces:**
- Consumes: scenario format (Task 2); tool names/args from `src/ai/tools.rs`: `get_editor_context` (no args), `describe_table {schema, table}`, `run_sql {sql}`.
- Produces: `shop.order_events` and the scenario used by `ai.tape` (Task 4). Values pinned here:
  - Table: `shop.order_events (id bigint PRIMARY KEY, order_id integer NOT NULL, kind text NOT NULL, created_at timestamptz NOT NULL)`, 600 000 rows from `generate_series` after `setseed(0.42)`, `order_id` spread over 1–20 000, `kind` from `('created','paid','packed','shipped','delivered','refunded')`, owner `demo`, then `ANALYZE shop.order_events`. No index on `order_id`.
  - Editor query (typed by the tape): `SELECT kind, count(*) FROM order_events WHERE order_id = 4242 GROUP BY kind;`
  - Index the agent creates: `CREATE INDEX order_events_order_id_idx ON order_events (order_id);`
  - `ai-drop.sql`: `DROP TABLE IF EXISTS shop.order_events;`

- [ ] **Step 1: Recording environment.** Make `vhs` (v0.12.2), `ttyd` and the Docker daemon available: try `go install github.com/charmbracelet/vhs@v0.12.2`, the `ttyd` release binary or apt package, and starting `dockerd`. Run `vhs --version`, `ttyd --version`, `docker compose up -d --wait pg18`. If any cannot be made to work, record that in the report: Tasks 4–5 then record through the **Demos** workflow (Task 4, Step 6) and this task verifies the SQL with any reachable PostgreSQL 18 (or reports it unverified).
- [ ] **Step 2: Write `ai.sql` / `ai-drop.sql`** with the pinned values (idempotent: `DROP TABLE IF EXISTS` first).
- [ ] **Step 3: Verify the plans** on `pg18` (seeded with `demos/seed/postgres.sql` then `ai.sql`), as role `demo`:
  - `EXPLAIN ANALYZE` of the editor query → contains `Seq Scan on order_events`, `Execution Time` ≥ 15 ms.
  - In one transaction: `CREATE INDEX …;` then `EXPLAIN ANALYZE` → contains `Index Scan` or `Bitmap Heap Scan` or `Index Only Scan`, `Execution Time` < 2 ms; `ROLLBACK`.
  Run each three times; if the before time is under 15 ms, raise the row count (keep it under 2 000 000) and update the pinned value here and in the report.
- [ ] **Step 4: Write `demos/ai/index-advice.json`** — 7 replies, one tool call each:
  1. `get_editor_context` (short text "Let me look at the query in your editor.")
  2. `describe_table {"schema":"shop","table":"order_events"}`
  3. `run_sql` `EXPLAIN ANALYZE <editor query>`
  4. `expect ["Seq Scan on order_events"]`, `capture {"before_ms": "Execution Time: ([0-9.]+) ms"}`; text only: explains the sequential scan over all rows for one `order_id`, recommends the pinned index, notes it would run in Free mode inside a transaction the user commits. Uses `{{before_ms}}`.
  5. `run_sql` the pinned `CREATE INDEX`
  6. `run_sql` `EXPLAIN ANALYZE <editor query>`
  7. `expect ["(Index Scan|Bitmap Heap Scan|Index Only Scan)"]`, `capture {"after_ms": "Execution Time: ([0-9.]+) ms"}`; text: before `{{before_ms}} ms` → after `{{after_ms}} ms`, the index is pending in the transaction, press Commit (F7) to keep it or Rollback (F8) to undo.
  Replies 1–3 and 5–6 may carry a one-line `thinking` block. No literal timing anywhere (`grep -E '[0-9]+(\.[0-9]+)? ms' demos/ai/index-advice.json` finds nothing outside `{{…}}` lines).
- [ ] **Step 5: Commit** `feat(demos): data and scenario of the AI index-advice demo`.

### Task 4: `ai.tape`, `demos.sh` support and the AI recording

**Files:**
- Modify: `scripts/demos.sh`
- Create: `demos/ai.tape`
- Modify: `demos/README.md`
- Generated: `docs/media/ai.{gif,png}`, `site/public/media/ai.{webm,mp4}`

**Interfaces:**
- Consumes: `DATABASETUI_DEMO_AI_URL` (Task 1), `demos/ai_replay.py` (Task 2), seed + scenario (Task 3).

- [ ] **Step 1: `demos.sh`.**
  - `cargo build --release --features demo`.
  - A tape whose header has `# needs: ai` implies `pg18` (start it as for `# needs: pg18`).
  - For that tape only: apply `demos/seed/ai.sql`; start `python3 demos/ai_replay.py demos/ai/index-advice.json --port <free port> --log "$work/ai-replay.log"`, wait for `ready`; run vhs with `DATABASETUI_DEMO_AI_URL=http://127.0.0.1:<port>` and `ANTHROPIC_API_KEY=demo-not-a-real-key`; afterwards stop the server and apply `ai-drop.sql`.
  - `cleanup` (the EXIT trap) also kills a running replay server and applies `ai-drop.sql` when the AI seed was applied, so a failed recording leaves nothing behind.
  - If the replay log shows a 400, the script exits non-zero with the log's last lines.
- [ ] **Step 2: `ai.tape`** (same header, theme, 1280x720, font as `demos/mouse.tape`; `# needs: ai`). Scene order per spec §4:
  1. Hidden: start, choose connection `shop` (password `demo`), new console, type the editor query, run it once with `F5` (so the result grid is there). Show.
  2. Open the AI tab (`Alt+5`; if VHS cannot send it, click the AI tab title through `keys.py`), accept the data notice, type `Why is this query slow? Suggest an index.`, `Enter`; wait until reply 4 has streamed.
  3. Click the mode button (`[Read-only Ctrl+L]`) → `● Free`; type `Go ahead, create it and measure again.`, `Enter`; wait until reply 7 has streamed.
  4. `Screenshot docs/media/ai.png` here (summary and `● Free · transaction open (1 change)` visible).
  5. Click `[Commit F7]`; hold 2 s.
  Mouse coordinates come from a test screen at 1280x720 (`keys.py` takes 1-based col/row).
- [ ] **Step 3: Record** `scripts/demos.sh ai`. Expected: exit 0; the log has 7 accepted requests and no 400.
- [ ] **Step 4: Check the still** `docs/media/ai.png` (open it): the call lines show `Seq Scan`/index scan with real ms, the agent's summary shows the same numbers, the header shows the open transaction, and the buttons bar is visible.
- [ ] **Step 5: `demos/README.md`:** the `ai` tape, `# needs: ai`, the replay server, the scenario format, and how to swap the scripted scenario for a real capture (record once with a real key, replace literal figures by `capture` + `{{…}}`).
- [ ] **Step 6 (only if Task 3 Step 1 found no local recorder):** push the branch, dispatch the **Demos** workflow on `claude/gifted-keller-i2cesd` with `names=ai` via `gh api -X POST repos/brabao/DatabaseTUI/actions/workflows/demos.yml/dispatches -f ref=claude/gifted-keller-i2cesd -f 'inputs[names]=ai'`, wait for the run, download the `demos` artifact (`gh api …/actions/runs/<id>/artifacts`), and copy `docs/media/ai.*` and `site/public/media/ai.*` into place.
- [ ] **Step 7: Commit** `feat(demos): AI index-advice demo` (script, tape, README, media).

### Task 5: Re-record every demo with the buttons

**Files:**
- Modify: `demos/overview.tape`, `demos/mouse.tape`
- Generated: all `docs/media/*.{gif,png}` and `site/public/media/*.{webm,mp4}` of the 19 existing tapes
- Modify (only if a scene changed): `heroVideo` in `site/src/i18n/landing.ts`; `![…]` alt texts in `docs/{en,pt-BR}/**/*.md`

- [ ] **Step 1: `overview.tape`:** replace the key that runs the query with a click on `[▶ Run F5]`; keep the rest of the scene.
- [ ] **Step 2: `mouse.tape`:** add clicks on toolbar buttons: `[▶ Run F5]` in the editor bar, `Export` in the result bar (then `Esc`), and `+` in the tabs bar. Keep its existing scenes.
- [ ] **Step 3: Record** `scripts/demos.sh` (all tapes, `ai` included). Expected: exit 0.
- [ ] **Step 4: Check** every `docs/media/*.png` still: the button bars are visible; none shows `order_events`.
- [ ] **Step 5:** Update `heroVideo` and alt texts only where a scene now shows something different.
- [ ] **Step 6: Commit** `docs(media): re-record demos with the clickable buttons`.

### Task 6: Landing spotlight for the AI agent

**Files:**
- Modify: `site/src/data/features.ts` (`Feature.spotlight?: boolean`; the `ai-agent` entry: `demo: 'ai'`, `spotlight: true`, no `snippet`)
- Create: `site/src/components/landing/AiSpotlight.astro`
- Modify: `site/src/components/landing/Landing.astro`
- Modify: `site/src/i18n/landing.ts` (`spotlight` texts, en and pt-br)
- Modify: `site/src/i18n.ts` (`subtagline`, en and pt-br)
- Modify: `site/scripts/check-features.mjs`, `site/scripts/check-features.test.mjs`
- Modify: `site/README.md` (the spotlight)

**Interfaces:**
- Consumes: `docs/media/ai.png`, `site/public/media/ai.{webm,mp4}` (Task 4); `DemoVideo` component.
- Produces in `landing.ts`, per locale:

```ts
spotlight: {
  eyebrow: string;            // en '-- the difference'
  title: string;
  lead: string;
  pillars: { title: string; text: string }[]; // exactly 3: runs real queries · proves it with numbers · you decide
  safety: string[];           // exactly 3: Read-only enforced by the database · notice of what leaves your machine, once per connection · key from ANTHROPIC_API_KEY or the keyring, never a file
  docs: string;               // link text to the AI agent guide
}
```

- [ ] **Step 1: Write the failing tests** in `check-features.test.mjs` for `checkSpotlight(features)` (exported from `check-features.mjs`): no spotlight → `['no spotlight feature']`; two → `['more than one spotlight: a, b']`; spotlight without `demo` → `['spotlight "a" has no demo']`; one with a demo → `[]`.
- [ ] **Step 2: Run** `cd site && npm test` → FAIL.
- [ ] **Step 3: Implement** `checkSpotlight` and call it in the main check with the others; implement `AiSpotlight.astro` as `<section id={feature.id}>` laid out per spec §5.6 (eyebrow, title, lead, the `ai` video through `DemoVideo`, 3 pillar cards, the safety strip, link to `docs/<lang>/guides/ai-agent`), styled with the existing landing CSS variables. `Landing.astro`: render it right after `Hero`; the per-feature sections skip the spotlight feature and are numbered among the remaining ones (`-- i / 21`); the wall keeps all 22 entries (its tile links to `#ai-agent`). Write the `spotlight` texts and the new `subtagline` (it names the AI agent; keep the four databases) in both languages from `docs/*/guides/ai-agent.md`.
- [ ] **Step 4: Run** `cd site && npm ci && npm test && npm run build && npm run check` → all pass (check-landing finds `section#ai-agent`, its video with poster, WebM, MP4, controls, no autoplay with reduced motion).
- [ ] **Step 5: Look at it:** screenshot `/DatabaseTUI/` and `/DatabaseTUI/pt-br/` at 1440x900 (preview server, Playwright, deviceScaleFactor 2) around the spotlight; confirm it sits right after the hero and reads well. Keep the screenshots in the scratchpad (not committed) for the final report.
- [ ] **Step 6: Commit** `feat(site): AI agent spotlight on the landing page`.

### Task 7: Docs and changelog

**Files:**
- Modify: `docs/en/guides/ai-agent.md`, `docs/pt-BR/guides/ai-agent.md`
- Modify: `CHANGELOG.md`

- [ ] **Step 1:** Add the GIF right after each guide's title paragraph, the same way other guides do (`![Asking the AI agent why a query is slow and letting it add an index](../../media/ai.gif)` in en; the Portuguese alt in pt-BR).
- [ ] **Step 2:** `CHANGELOG.md` (Unreleased): the AI demo, the spotlight on the site, demos re-recorded with buttons.
- [ ] **Step 3: Run** `cd site && npm run build && npm run check` → pass (the GIF resolves).
- [ ] **Step 4: Commit** `docs: AI agent demo in the guide and changelog`.
