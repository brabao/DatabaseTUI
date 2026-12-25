# Architecture

This is a short overview. The full design lives in
[`docs/superpowers/specs/2026-11-28-databasetui-design.md`](superpowers/specs/2026-11-28-databasetui-design.md);
section numbers below refer to it.

## Modules (spec §7.2)

| Module | Responsibility |
|---|---|
| `app` | The `App` state machine: tabs, layout and focus, the action table (`app::keys`, the source of dispatch, help, palette and status bar), the panel navigation layer (`app::nav`), the mouse (`app::mouse`, over the `ui::hit` map of what the last frame drew), the glue to the vim engine (`app::vim`), running statements, result tabs (`app::results`), the history writer task, session restore and the persistence task (`app::persist`), drawing |
| `ui` | Panel widgets and their navigation (Files, Databases tree, Result grid, Output, tabs bar, status bar, find bar, the vim command line `ui::cmdline`, the panel input line `ui::input_line`), modals (including the command palette, the copy/export dialogs and the text viewer), theme |
| `editor` | Rope buffer, cursor, selection, undo/redo with undo groups, the standard keymap (`editor::keymap`) and mouse (`editor::mouse`), the vim keymap (`editor::vim`, its mouse in `editor::vim::mouse`), the highlighted view (and its `EditorGeometry`, which turns a screen cell into a buffer position), the per-line token cache (`editor::tokens::TokenCache`), find/replace (`editor::search`, regex-based; `editor::find`, the find bar state), `.editorconfig` rules (`editor::editorconfig`), buffer marks, the live snippet session (`editor::snippet`) and the state of the completion list (`editor::completion`) |
| `fuzzy` | Fuzzy matching and accent/case folding (`fuzzy::fold`), used by the command palette, the Output search, the tree filters, the grid search and autocomplete; `fuzzy::Matcher` reuses its buffers and reports the matched positions |
| `clipboard` | Internal clipboard, OSC 52 sequences (1,000,000 base64 byte cap) and the `arboard` system clipboard on its own thread |
| `lang` | The language of a connection (`Language::Sql(Dialect)` or `Language::MongoShell`, picked with `Language::for_kind`): the single entry point for the text functions that depend on it (`tokenize`, `tokenize_from`, `split_statements`, `statement_at`, `classify`) and the neutral `TokenKind` and `LexState` the editor highlights with. For SQL it delegates to `sql`, for MongoDB to `mongo`, whose lexer reads a `SELECT` with the one of `sql` |
| `sql` | Tolerant lexer (highlighting, per dialect; `Dialect::Mongodb` is only for the `SELECT`s in a MongoDB script), statement splitting, "statement under the cursor", classification, the SQL-only features (formatter input, `EXPLAIN`, parameters, the subquery under the cursor, production rules; callers get the dialect with `Language::sql_dialect()`), the safety rules (`sql::safety`: destructive statements, PostgreSQL statements that cannot run in a transaction, MySQL implicit commits) and the autocompletion core (`sql::complete`, see [Completion (M6)](#completion-m6)) |
| `mongo` | The text of a MongoDB script, pure, no I/O: the JavaScript lexer (`mongo::lexer`), statement splitting and the top-level `const`/`let`/`class` rewrite (`mongo::split`), the statement starts an editor tab keeps across edits (`mongo::starts`), the shell commands `use`, `show` and `it` (`mongo::shell`), the method lists of the shell's objects and its global functions, one source for the "not a method" error and autocomplete (`mongo::methods`), the stages and `$` operators (`mongo::operators`), the context and the candidates of autocomplete (`mongo::complete`) and the connection URI (`mongo::uri`: a pasted URI into form fields, the string the driver parses, without credentials or TLS options, and the masked drawing of a URI or of its options), and `SELECT` as an `aggregate` (`mongo::sql`). See [MongoDB (stage 2a)](#mongodb-stage-2a), [MongoDB (stage 2b)](#mongodb-stage-2b), [MongoDB (stage 4)](#mongodb-stage-4) and [MongoDB (stage 5)](#mongodb-stage-5) |
| `db` | `Driver`/`Session` traits, neutral types, the per-tab session worker (`db::worker`), one file per SQL driver (`sqlite`, `postgres`, `mysql` for MySQL and MariaDB), what the network drivers share (`db::net`), the transaction tracker (`db::tx`), the log of what a statement wrote (`db::journal`) and the MongoDB driver (`db::mongo`: `convert` for BSON to grid values and relaxed Extended JSON, `barrier` for the operation classes, `structure` for the fields inferred from sampled documents and the conversion of indexes, `backend` for the server operations the shell needs, `writes` for the ones that change the server, their options and their counts, `tx` for which operations run in a transaction, `outcome` for what is known of a write once it was answered, `engine` for the embedded JavaScript engine and its shell API, `session` for `MongoSession`, `client` and `connect` for the official driver and its options) |
| `headless` | The core of the command line and the MCP server, without UI: errors and exit codes (`CliError`, `ErrorCode`), the access rules (`headless::access`), connection targets and `--url` (`headless::target`), passwords (`headless::password`), and running statements (`headless::run`) and MongoDB scripts (`headless::script`). Its front ends are `cli` (the `databasetui` commands) and `mcp` (the MCP server); see [MongoDB (stage 2c)](#mongodb-stage-2c) and [MongoDB (stage 3)](#mongodb-stage-3) |
| `ai` | The AI agent: `ai::guard` (the statement guard of the two modes), `ai::types` and `ai::provider` (neutral messages and the `Provider` trait), `ai::http` (the transport of every provider: keys, retries and errors, over rustls), `ai::sse` (the framing of the streamed replies), `ai::anthropic` (the Messages API: Anthropic, OpenRouter and Ollama), `ai::responses` (the Responses API: OpenAI and xAI), `ai::openrouter` and `ai::ollama` (their model lists), `ai::tools` (tool specs, parsing and result shaping), `ai::prompt`, `ai::conversation` (the append-only history), `ai::fates` (what became of the agent's writes on MongoDB) and `ai::agent` (the loop, `spawn_turn`). The App side is `app::ai` (conversations, the agent's session, Free mode, `app::ai::mongo` for a MongoDB one, the keys and notice, the model list) |
| `secrets` | Database and SSH secrets: the `Secret` type, the process memory layer and the OS keyring behind `SecretStore` |
| `ssh` | SSH tunnels: `ssh::config` (`ssh_config` resolver), `ssh::known_hosts`, `ssh::auth`, `ssh::keys`, `ssh::hop` (login to a hop, chain, `ProxyCommand`), `ssh::tunnel` (shared tunnels and private sockets; `ssh::tunnel::socks`, the SOCKS5 front of a lease for the MongoDB driver), `ssh::prompt` (live questions), `ssh::deadline`, `ssh::env` (`SshEnv`) |
| `metadata` | Client-side metadata cache per connection and database (`MetaKey`: databases, schemas, tables, columns, keys), with generations and per-schema load state, and the indexed read-only `Catalog` view autocomplete queries |
| `plan` | Query plans (M7): the neutral `Plan`/`PlanNode` tree, the converters from each database's `EXPLAIN` text (PostgreSQL JSON, MySQL TREE, MariaDB JSON, SQLite rows, MongoDB's reply) and the derived metrics. Pure, no I/O |
| `format` | The SQL formatter (M7): `structure` (a shallow statement tree), `layout` (the "fits or breaks" engine), `phrases` (keyword phrases such as `WITH TIME ZONE`) and `guard` (the token check). Pure, no I/O |
| `snippets` | Snippet bodies (`snippets::parse_body`), the built-ins and the `snippets.toml` store (`SnippetStore`) |
| `result` | Paged result set, the result tabs of a run and grid cursor state |
| `result_text` | The text view of a result: what the statement printed, each loaded row as indented JSON (`TextFlavor::Documents`, relaxed Extended JSON, for MongoDB; `TextFlavor::Rows`, the JSON export's objects, for SQL), then a failed statement's error; only a line index per row is kept |
| `export` | Result serializers (CSV, TSV, JSON, JSON Lines, Markdown, SQL INSERT, HTML, aligned text) and background file exports (`export::job`) |
| `output` | Execution history: the `history.sqlite` store and the Output panel state |
| `session` | Shape of `session.toml` (open tabs, connections, cursors, panels, the AI model chosen), loading and serializing it |
| `workspace` | Sandboxed SQL folder: listing and file I/O |
| `config` | Saved connections (network fields, password mode, TLS, transaction mode; never a password), `config.toml` settings (`config::settings`, including `keymap` and `connect_timeout_secs`) and the file-to-connection index (`config::file_connections`, connection and database) |
| `paths` | Config, data and workspace directories (`DATABASETUI_HOME` override), user-typed paths |
| `i18n` | Locales (`en`, `pt-BR`) and message lookup |

## Actions and key bindings

`app::keys` holds one `Action` enum (everything a shortcut can do), the default table
`DEFAULT_BINDINGS` (`DefaultBinding { action, chords, scope, keymaps }`) and the
effective table `Bindings`, built once at startup by `Bindings::build` from the defaults
and the `[keys]` section of `config.toml` (`config::keys::KeySettings`, read unvalidated).
Scopes are `Global`, `OutsideEditor` and `Panel(Files | Databases | Result | Plan |
Output)`, and `keymaps` either `Both` or `StandardOnly` (`Esc` back to the editor is
standard-only: with vim it cancels what is pending in the panel). A key matches when the
key code matches (letters ignoring case only with `Ctrl`/`Alt`) and the `CONTROL` and
`ALT` bits are equal; on keys that are not characters `SHIFT` must match too (except on
`BackTab`), on characters it is ignored. `Bindings::action_for` resolves a key for the
current focus and keymap (`KeyContext`), `App::dispatch` handles the action, and the help
dialog, the status-bar hint, the command palette and the messages that name a key read
the same `Bindings` (`Action::title`, `Bindings::keys_label`, `Bindings::key_hint`). A
panel action run from the palette shows and focuses its panel and acts on its selection.

`Bindings::build` validates `[keys]`: each action has a `config_name` in the tables of its
default scopes (`[keys]` for global and outside-the-editor actions, `[keys.files]` and so
on for the panels); a user entry replaces the action's keys in that table. In `[keys]` a
typing key (a plain character, `Tab`, `Enter`, the arrows, ...) becomes `OutsideEditor`,
any other key `Global`. Every problem (unknown table or action, unreadable key, conflict)
is a translated warning shown at startup, and the entry is dropped as a whole. Scopes
overlap as follows: `Global` with everything, `OutsideEditor` with itself and the panels,
a panel with itself. `resolve` settles conflicts: first a user key against another
action's default key drops the user's entry; then, between two user entries, the later one
in table order (`KeyTable::ALL`, then `Action::ALL`, the order of the remapping-keys page) goes; this repeats
until nothing conflicts, since a dropped entry gives its defaults back. Then the dropped
entries that fit again (dropped because of an entry that went later) come back, and the
warnings are computed from the final table. Informative warnings (the key still wins): with
vim, a user's global `Ctrl` key vim uses; with the standard keymap, a global key on an
editor editing key (`Ctrl+Z/Y/X/C/V/A`, `Ctrl+Space`); and a key that works in a panel on
one of the panels' navigation keys (`is_nav_key`, which asks `NavKeys::translate`).
`[keys.vim]` gives the leader keys (`LeaderKeys`), kept in `editor::vim::VimShared`, and
resolves its conflicts the same way.

Actions without a shortcut (`ToggleKeymap`, `ToggleButtons`, `ToggleTxMode`, `ReloadSnippets`) are listed in
`Action::PALETTE_ONLY`: the palette shows them, and the table must not bind them.

### Key routing

`App::on_key` gives every key to the first of these that takes it:

1. an open modal (dialogs, the palette, the help);
2. the input line of the focused panel while it is being edited
   (`ui::input_line::LineInput`: the Output search, the Files and Databases filters, the
   grid search);
3. `Esc` with a tree filter or grid search applied (not being edited): it clears it, in
   both keymaps, before `Esc` can mean anything else;
4. the editor's find bar (`Ctrl+F` / `Ctrl+H` exist in both keymaps);
5. the vim command line (`:`, `/`, `?`) while it is open; it hands back F keys and the
   `Ctrl`/`Alt` chords it does not use (`NotHandled`), so they reach the table;
6. the action table (`Bindings::action_for`);
7. with the editor focused, the completion keys (the open list, the snippet session,
   `Ctrl+Space`, `Tab` after a snippet prefix; see [Completion (M6)](#completion-m6)),
   then the vim engine (vim keymap) or `editor::keymap` (standard);
   with a panel focused, the navigation layer.

The table comes before the vim engine on purpose: every global shortcut has `Ctrl`, `Alt`
or an F key and works in any vim mode or pending state, insert included, so `Ctrl+W`,
`Ctrl+H`, `Ctrl+F` and `Ctrl+T` keep their app meaning in insert mode. The engine only
uses chords the table leaves free (`Ctrl+r`, `Ctrl+v`, `Ctrl+d`, `Ctrl+u`, `Ctrl+c`).
A shortcut taken in the middle of an insert keeps it one undo step: the group belongs to
the tab's buffer, so switching to another tab and back continues the same insert, and a
keymap switch closes it as one step (`Vim::reset`, which never replicates a half-typed
block insert onto the other lines).

`app::nav` turns keys into `Nav` moves (`NavKeys::translate`: arrows, `PgUp`/`PgDn`,
`Home`/`End` and `Ctrl+Home`/`Ctrl+End` in both keymaps, plus `h j k l`, `gg`, `G`,
`{n}G`, `0`, `^`, `$`, `Ctrl+d`/`Ctrl+u` and counts with vim), listed for the help and
the shortcuts reference in `NAV_HELP`. Each panel applies them with its own `nav`
(`FilesPanelState`, `DbTree`, `GridState`, `OutputPanelState`). `NavKeys` keeps the
pending count or `g` between keys and is reset whenever a key goes elsewhere or the focus
changes. Leaving a panel ends the editing of its input line and keeps the text.

To add a shortcut: add an `Action` variant (and to `Action::ALL` and `Action::title`), add
a `Binding`, handle it in `dispatch`, and update the tables of `reference/shortcuts.md` and
`customization/remapping-keys.md` in `docs/en` and `docs/pt-BR` (`tests/docs_shortcuts*.rs`
fail when they drift from the table, `NAV_HELP`, `COMPLETION_HELP` and `VIM_HELP`).

`Ctrl+P` is in the table (the palette), but the editor offers it to the completion list
first: with the list open it moves up, and in vim's insert mode it opens the list (vim's
own completion key), so the palette is reached with `Esc` then `Ctrl+P` there. With the
list closed, in the standard keymap and in vim's normal mode, it is the palette.

## Vim mode (spec §7.7)

`editor::vim` is a pure layer over `Buffer`: it depends only on the buffer,
`editor::search`, `i18n` and crossterm's key events, and does no I/O.

- `Vim` is the per-tab state (`EditorTab.vim`): the mode, the keys of the command being
  typed, the visual anchor and the last visual selection (for `gv` and `'<`/`'>`), the
  command line and the highlight cache. `VimShared` (`App.vim`) holds what vim shares
  between windows: the unnamed register, the last change for `.`, the last `f`/`t`, the
  last search and whether its matches are highlighted.
- `Vim::handle_key(&mut VimShared, &mut Buffer, KeyEvent, &VimContext) -> VimOutcome`
  applies one key. Whatever needs the app comes back as a `VimOutcome`: `Copied` (to the
  clipboard), `Paste(PasteRequest)` (read the clipboard, then `Vim::apply_paste`; the
  request carries the buffer version, and a stale paste is dropped), `Run`,
  `Explain { analyze }` (`<Space>e` / `<Space>E`), `Format { lines }` (`=` with a motion,
  `==`, `=` in visual and `<Space>f`; `None` is the whole file, and the app formats),
  `Ex` (`:w`, `:q`, `:wq`, `:x`, `:e`), `Info` / `Error` (status bar). `app::vim` carries
  them out.
- Submodules: `motion` (motions and their exclusive/inclusive/linewise kind), `ops`
  (operators, the register, put), `textobj`, `visual`, `block` (visual block geometry
  and the replicated insert), `search` (vim patterns to `SearchQuery`, windowed search,
  highlight of the lines on screen), `cmdline` and `ex` (the `:` parser and `:s`), and
  `notation` (`keys("d2w<Esc>")`, also used to show pending keys).
- Tests are tables of "text with a `|` cursor + keys → expected text with cursor"
  (`editor::vim::tests`, `case(start, keys, want)` and `run`), including
  `edge_cases_never_panic`, which runs every motion and operator from every position of
  awkward texts (empty, one line, tabs, `ação`, `東京`). App-level flows live in
  `tests/vim_flow.rs` with `TestApp::vim()` and `TestApp::keys("…")` from
  `tests/common/app.rs`.
- The mode label and pending keys go to the status bar and the editor border
  (`App::vim_status`); `App::cursor_shape` picks the terminal cursor (block, bar,
  underline or the terminal's own), which `main.rs` sets with `SetCursorStyle` after a
  draw and restores on exit.

### Undo groups

`Buffer::begin_group` / `end_group` (nestable) make every edit in between one undo step;
an empty group adds none, and `undo`/`redo` close an open group first. Each step keeps
the cursor and selection it started from, so `undo` restores the selection (in the
standard keymap too) and `undo_step` / `redo_step` say where the step starts (vim's `u`
puts the cursor there). Vim opens a group at the first key of a change and closes it when
it is back in normal mode: a command and the insert it opened, a `.`, a `:s` and a block
insert with its copies are each one step. Typing outside groups still merges into one
step per run of typing, and a save inside a group (its `.editorconfig` fixes) stays in
that step.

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

## Startup

`main` reads the settings and the environment, starts the runtime and builds the `App`,
then draws the first frame before anything else. Budget: under 200 ms to the first frame
with a heavy profile (`tests/startup_bench.rs`; see CONTRIBUTING). The rules:

- Nothing before the first frame touches the network or the keyring, or reads in
  proportion to the history (the history task loads it and reports it as an event).
- The terminal is asked nothing before the first frame. `setup_terminal` writes the
  alternate screen, bracketed paste, the mouse modes and a plain clear (`write_setup`,
  unit-tested to contain no query); it does not use ratatui's `Terminal::clear`, which asks
  for the cursor position. The one query, the kitty keyboard protocol check
  (`supports_keyboard_enhancement`, one round trip or crossterm's 2 s timeout), runs after
  the first frame and before the input thread starts reading, since its answer arrives on
  the input.
- Work above about 1 ms in the heavy profile happens after the first frame, in
  `App::finish_startup` (called by `main` right after it, and by `App::handle` before any
  event, so no event sees the unfinished state; only the missing-files and snippets
  warnings arrive after the first frame): restored file tabs other than the active one
  are opened empty and their files read there, and `snippets.toml` is parsed on a thread
  of its own and taken there. A tab's tokens are lexed when the tab is first drawn, so
  inactive tabs are not lexed at startup; the active tab's are, since the first frame
  shows them.

## Mouse (M8)

Every frame registers what it drew in a `ui::hit::HitMap`: widgets push rectangles with a
`Target` (a panel, the editor's text, a tab, a tree row or its marker, a grid cell or
header, an Output or plan row, a divider strip, a dialog and its list rows, the
completion list and its rows), back to front, and the map answers which target lies under
a pointer (the last pushed wins). The map belongs to the frame, so a click always acts on
what the user saw. `app::mouse` maps clicks, double clicks, drags and the wheel to the
same actions the keys use (it does not have its own behaviour for focus, tree actions,
tab switching or dialog answers); with a dialog open only the dialog answers. The editor's
text area is turned into a buffer position by `EditorGeometry::pos_at`, rebuilt at event
time from the tab's buffer and view and the last drawn area, so a gutter that gained a
digit does not misplace a click; the standard keymap is in `editor::mouse`, vim's in
`editor::vim::mouse` (a click is a count-less motion that never enters `.` or the undo
history, except that a click in insert mode ends the insert typed so far, as the arrows
do in Vim; see the design's section 10).

Mouse capture (modes 1000, 1002 and 1006, never 1003) is written by `setup_terminal` after
the alternate screen when `mouse = true`, and undone on exit and in the panic hook
(`EnableMouse`/`DisableMouse`, unit-tested for the sequences). Lists that keep their own
first visible row (Files, Databases, Output, the grid, the plan) clamp it to
`len - height` when they shrink, so a click never makes a list jump.

## Theme and color mode (M8)

`ui::theme::Theme` holds the semantic colors; nothing outside it names a color (a test
scans the sources for that). `main` reads `COLORTERM` and `TERM` once (`detect_modes`) and
puts the resulting `ColorMode` (`Truecolor` or `Indexed256`) in `Settings::color_mode`, a
`serde(skip)` field, so `App::new` keeps its signature and `TestApp` gets `Indexed256`.
`Theme::resolve(table, mode)` builds the theme from the raw `[theme]` value of
`config.toml`: the dark or light base palette (hand-picked in both `Rgb` and a 256-color
form, never the 16 system colors), then the overrides (a name, `"#rrggbb"`, or a number
from 0 to 255; hex values go through `nearest_256` in 256-color mode). Every problem is a
translated warning for the startup messages and leaves that field alone; a bad `[theme]`
never resets the rest of the file.

## Panel sizes (M8)

`app::layout::PanelSizes` (`left_pct: Option<u16>`, `files_pct`, `bottom_pct`) feeds
`layout::compute`, which returns the panel rectangles and the divider strips the mouse
drags. `left_pct = None` keeps the default rule (22% of the width, clamped to 24..40
columns); `Some(p)` is a user choice, clamped to 16 columns up to leaving 40 for the
editor. `Alt+Shift`+arrows (`nudge`) and a divider drag (`set_from_pointer`) store the
percentage whose drawn size is closest to the target; `reset` (double click on a divider,
or "Reset layout" in the palette) goes back to the defaults. The sizes are saved in
`session.toml` only when they differ from the defaults, and old sessions without them
still load.

## The `testing` feature (M8)

The in-memory fake driver (`db::testing`) and the fake SSH tunnel exist only under
`cfg(any(test, feature = "testing"))`. Integration tests and examples get the feature from
a self dev-dependency (`databasetui = { path = ".", features = ["testing"] }`); a release
build cannot select a fake driver and does not contain one.

## Release (M8)

`.github/workflows/release.yml` builds `databasetui` for four targets (static musl on
x86_64 and aarch64 Linux, native macOS on both architectures) with `--locked`, smoke-tests
`--version`, packs `databasetui-<target>.tar.gz`, writes `SHA256SUMS`, attests provenance
(only on a `v*` tag) and creates a draft GitHub Release. On the musl targets `mimalloc` is
the global allocator (`#[cfg(target_env = "musl")]` in `main.rs`): musl's allocator made the
formatter and the editor sync about twice as slow. `install.sh` (POSIX `sh`, curl only,
SHA-256 checked, tested by `scripts/test-install.sh` against a fake release) installs the
binary. Release profile: thin LTO, one codegen unit, `strip`. The steps, the dry run and the
future channels are in [RELEASING.md](RELEASING.md).

## Concurrency model (spec §7.3)

- The main thread runs the UI loop: it drains one `std::sync::mpsc` channel of
  `AppEvent`s (terminal input from a dedicated input thread, worker events, history
  updates, ticks), updates the `App` and draws. It never performs database or network
  I/O and never blocks on a worker.
- Each session (an editor tab bound to a connection) is a tokio task, the session worker
  in `db::worker`, started by `spawn_session(SessionSpec)`. It receives `SessionCommand`s
  (`Execute`, `Explain`, `FetchMore`, `StopReading`, `Cancel`, `ConfirmAbortTx`,
  `LoadMetadata`, `Commit`, `Rollback`, `SetTxMode`, `UseDatabase`, `ConfirmOpAnswer`,
  `Close`) and reports `SessionEvent`s (`Connected` / `ConnectFailed`, then per statement
  `Started`, `Columns`, `Rows` (with `MoreColumns` for keys that appear late, and for a
  MongoDB statement `Log` for what it printed and `ConfirmOp` for an operation that waits
  for a yes), and `Done` or `Failed` (an explain emits `Plan` instead of `Columns` and
  `Rows`); `Metadata` and `TxDone` answers; `TxState`, `DatabaseChanged` and `Draining` as
  the session changes; `Disconnected` when the connection is lost). A second task watches
  the worker and reports `WorkerDied` if it panics. The full event protocol (paging by 500
  rows, which statement waits for `FetchMore`, what a cancelled or superseded statement
  reports, how a pending result is released, why a cancel is awaited before the next
  statement) is documented at the top of [`src/db/worker.rs`](../src/db/worker.rs).
- Every tab owns its own physical connection, so transactions and session variables
  never leak between tabs. The Databases tree uses separate workers for metadata,
  keyed by `MetaKey` (connection, database): one per connection for MySQL, MariaDB,
  MongoDB and SQLite, and one per expanded database for PostgreSQL, whose tree has a
  database level (the list of databases is asked to the default database's worker).
- Execution history is written by its own tokio task (`app::history`), fed over a
  channel, so a slow disk never stalls the UI.
- File exports run off the UI thread (`export::job`): loaded rows are written by a
  `spawn_blocking` task; "export all" runs the statement again on an extra physical
  connection and streams its rows to a blocking writer. Both write a `.{name}.part`
  file next to the destination and rename it at the end; errors and cancellation
  remove it.
- Cancellation uses each database's native mechanism (for SQLite,
  `sqlite3_interrupt`, repeated until the statement returns; for MongoDB, the engine's
  interrupt and the server's own reaction, see [MongoDB (stage 2a)](#mongodb-stage-2a)),
  not just dropping the future. The worker waits for a cancellation to complete (5 s at most, then it
  closes the connection) before it starts anything else on the session, so a cancel
  never reaches the next statement.
- The transaction state of network sessions is followed by a pure tracker
  (`db::tx::Tracker`) inside each session; SQLite reads its real state.

## AI agent

`ai` has no I/O of its own besides the HTTP call and never touches the UI. The loop
(`ai::agent`) runs as one tokio task per question, started by `spawn_turn(rt, id, spec,
events)`. It asks the `Provider` (the Messages or the Responses API over streaming
HTTP, as `ProviderKind` says; a scripted fake in tests),
and reports back through `AppEvent::Agent(ConversationId, AgentEvent)` on the same channel
as every other event: `Delta`s of the reply, the complete `Assistant` message, `ToolCall`,
`ToolResults`, and the end (`Finished`, `StepLimit` or `Failed`, with the token usage).

A tool call carries a `ToolReply`, a one-shot channel. The task waits for it, so the loop
and the `App` never block each other: the `App` runs the tool on the UI thread without
I/O (structure tools answer from the `MetadataCache` and load what is missing through the
normal metadata path; `get_editor_context` reads the tab) and answers through `reply`. A
reply dropped without an answer counts as a cancelled call. Only `JoinHandle::abort` stops
a task; events already queued from an aborted question are still delivered, so each
question gets a fresh `ConversationId` and the `App` ignores events of ids it no longer
waits for (a cancelled question, a closed tab, a changed connection).

The next conversation uses the model picked in the list (`Modal::AiModels`, kept in
`session.toml`), else the `[ai]` provider (`app::ai::models`). A conversation records its
entry with its first question and keeps it: the history holds the model's own opaque blocks
(`AssistantTurn::raw`), which another model cannot take. The API keys and their keyring lookups
are per `ProviderKind` (Ollama has none); the first-use notice is per
`ProviderSettings::notice_id`, whoever gets the data. OpenRouter's catalog and the models of
an Ollama server are fetched through the `ProviderFactory` when the list opens, so tests
script them too.

`run_sql` runs on the agent's own session: a second `spawn_session` with the tab's
`ConnectionConfig` and database, opened by the first call, kept per conversation and
closed with it. Its events arrive as `AppEvent::Session` with an id from the same counter
as the editor's sessions, and `App` routes them to the conversation that owns the id
(`app::ai::session`) instead of a tab. Read-only mode opens the session read-only
(`ConnectTarget::read_only`: `BEGIN READ ONLY` per statement on PostgreSQL, `START
TRANSACTION READ ONLY` on MySQL and MariaDB, a read-only open on SQLite) after the
statement guard accepted the statement; Free mode opens it in manual transaction mode, and
the guard's verdict can ask the user first (`Modal::AiConfirm`, shown only while the AI tab
of that conversation has focus). `F7`/`F8` with the AI tab focused send `Commit` and
`Rollback` to that session, and the agent's transaction takes part in `AfterTx` like the
editor's (`TxTarget::Agent`). A statement past `[ai.agent] query_timeout` is cancelled by
`poll_timers`; a session whose transaction is lost reports it (`TxLost`) and tells the
model. On MongoDB the tool is `run_query`, the session's `Policy` takes the place of the
statement guard, and what was saved comes from a log of the writes: see
[MongoDB (stage 4)](#mongodb-stage-4).

## Driver trait (spec §7.4)

Drivers sit behind a common interface, which also allows ADBC/ODBC drivers later:

```rust
#[async_trait]
pub trait Driver: Send + Sync {
    fn kind(&self) -> DriverKind;
    // `ConnectTarget`: the saved connection, database, resolved password, timeout.
    async fn connect(&self, target: &ConnectTarget) -> Result<Box<dyn Session>>;
}

#[async_trait]
pub trait Session: Send {
    async fn execute(&mut self, sql: &str, sink: RowSink) -> Result<ExecSummary>;
    fn cancel_handle(&self) -> CancelHandle; // async `cancel()`
    fn tx_state(&self) -> TxState;
    async fn explain(&mut self, sql: &str, analyze: bool) -> Result<RawPlan>;
    async fn commit(&mut self) -> Result<()>;
    async fn list_tables(&mut self, schema: &str) -> Result<Vec<TableInfo>>;
    // ... see `src/db/mod.rs` for the complete list
}
```

Every connection the app opens goes through `db::open_session`, which resolves the
password (`secrets`) and bounds connecting by the connect timeout.

Values arrive as a neutral `Value` type; unmapped database types become text and never
make a query fail.

The core asks what an engine can do instead of which engine it is: `DriverKind::caps()`
returns a static `Caps` (`database_level`, `file_based`, `default_port`), known before
connecting. Two additions to the result model serve engines that are not SQL (MongoDB emits
both): `Value::Missing` (a field absent from a document, different from
`NULL`; the grid draws it empty and the serializers omit or blank it) and
`SinkMsg::MoreColumns` / `SessionEvent::MoreColumns` (columns that appear after the first
rows; `ResultSet::extend_columns` appends them and fills loaded rows with `Missing`).

## Network drivers (M4)

`db::postgres` and `db::mysql` (MySQL and MariaDB, told apart by the server's version
string, with differences keyed on `ServerVersion`) are built on `sqlx`.

- **Text protocol for user statements.** `Session::execute` runs what the user typed with
  `sqlx::raw_sql` (PostgreSQL's simple query protocol, MySQL's `COM_QUERY`), never as a
  prepared statement: every column arrives as text, so unknown types (extensions, enums,
  arrays, geometry) become `Value::Other` instead of failing, session statements
  (`SET`, `USE`, `BEGIN`) behave as in the official clients, and no prepared-statement
  cache grows with every query typed. The column type (OID, MySQL `ColumnType`) picks the
  `Value` variant and the text is converted; text that does not convert stays
  `Value::Other`. One exception: on MySQL a zero-row `SELECT` is prepared to get the
  grid's column headers. Metadata and internal queries are prepared statements with
  bound parameters, never concatenated identifiers.
- **`db::net`** holds what both drivers share: the text to `Value` conversion, the filter
  that removes the password from server messages, connection-loss detection
  (`DbError::ConnectionLost`) and the short side connections used for cancelling.
- **Sessions like the official client.** MySQL and MariaDB keep the server's `sql_mode`
  and time zone (sqlx's `PIPES_AS_CONCAT` and `+00:00` are turned off). PostgreSQL
  options are built field by field without `.pgpass`, and `main` removes the `PG*`
  variables from the environment, so a connection depends only on what is saved. sqlx
  forces `TimeZone = UTC` on PostgreSQL (a documented limitation).
- **Connecting** is bounded by `connect_timeout_secs` and the version is checked against
  `Product::minimum`; a MariaDB behind a `mysql` connection (or the other way round) is
  driven as the server it is, and the app warns once. The worker reads its commands while
  it connects: a `Cancel` (`F9`), a `Close` or dropping every handle abandons the attempt
  with `ConnectFailed(Cancelled)`, which the app records as cancelled (`ConnectAborted`),
  and the other commands wait for the session (only the latest `Execute`).

### Passwords (`secrets`)

`ConnectionConfig` never holds a password. `Secrets` answers from the process memory
first, then from the OS keyring (`keyring-core` with the pure-Rust Secret Service store on
Linux and the Keychain on macOS; service `databasetui`, user = connection id). Every
keyring call runs in `spawn_blocking` with a 5 s timeout, off the UI thread; the first
failure switches the keyring off for the process and the app warns once. A password
travels as a `Secret`, whose `Debug`/`Display` print `***` and which zeroes its bytes
when dropped (best effort: sqlx's connect options keep ordinary `String` copies, so they
are never formatted with `Debug`). When no password is known, or the server rejects it,
the connection fails with `DbError::PasswordRequired` / an auth error; the app keeps the
action that needed it as a `PendingConnect` (run, metadata, export, test, database list),
opens the password dialog and replays the action. In `keyring` mode a prompted password
is stored only after it worked.

### Cancelling and releasing a session

A `CancelHandle` belongs to one statement generation, so a cancel that arrives after its
statement ended does nothing. PostgreSQL cancels with `pg_cancel_backend(pid)` and MySQL
and MariaDB with `KILL QUERY id`, each on a short side connection (the pid / connection
id is read at connect); SQLite keeps `sqlite3_interrupt`, repeated every 50 ms while the
generation lives (`Session::cancel_retry`). Because the server applies the cancel to
whatever runs when it arrives, the worker awaits it (5 s) before starting anything else
on the session; if it does not answer, the worker closes the connection and reports
`Disconnected { error: CancelTimeout, .. }`.

A session that still has a result pending (a new run, Commit, Rollback, `UseDatabase`, or
the first-page cut of a non-last `SELECT`) is released by `Session::release_policy`:
`CancelThenDrain` with no transaction open, on MySQL and MariaDB (where `KILL QUERY`
undoes only the statement) and before a Rollback; `DrainOnly` for a PostgreSQL or MongoDB
transaction, where a cancel would abort it. The worker emits `Draining` while it reads
the rest, and `SessionCommand::ConfirmAbortTx` lets the user cancel anyway.

### Transaction state

`TxState` is `Idle`, `Open`, `Failed` (PostgreSQL: an error inside a transaction; MongoDB:
anything in it failed, or the server ended it) or `Unknown`, and `TxMode` is `Auto` or
`Manual`. SQLite reads its real state (`sqlite3_get_autocommit`). The network sessions own
a `db::tx::Tracker`, a pure state machine fed with every statement (`before` decides
whether to send the manual-mode `BEGIN` first or to refuse a statement that cannot run
inside the open transaction; `after` applies its outcome). Rules live in `db::tx` and
`sql::safety` and are tested as tables (MongoDB has no tracker: `db::mongo::tx::TxControl`
knows its transaction, because it opens and ends it): `BEGIN`/`COMMIT`/`ROLLBACK`,
PostgreSQL's `Failed` on error, MySQL implicit commits, manual mode on MySQL through `SET
autocommit = 0`, and `CALL`/`DO`, which are deterministic on PostgreSQL. When the tracker
cannot predict the outcome (MySQL and MariaDB after `CALL`, `SET … autocommit`, `USE`),
`Session::sync_after` asks the worker to run `Session::sync_state` (`SELECT @@autocommit,
DATABASE()`, plus `@@in_transaction` on MariaDB) before reporting; a changed autocommit
flag becomes the tab's mode and a changed database the tab's database. Without
`@@in_transaction`, MySQL reports `Unknown` after a `CALL`. A driver's own manual-mode
`BEGIN` before a statement that fails is rolled back, so the state stays `Idle`.

The worker reports `TxState` whenever the state or mode changes. The app shows it on the
tab (`app::tx`) and, before closing a tab, switching its connection or database, editing
or deleting its connection, switching its mode or quitting, opens `Modal::TxClose` and
continues (`AfterTx`) only after `Commit`/`Rollback` answered (10 s at most). While a
manual-mode statement runs or holds a page, the app treats the state as `Unknown`.

### Databases, tabs and metadata keys

Each tab has a `connection_id` and a `database: Option<String>`; the label is
`[connection/database]`. On PostgreSQL (`Session::has_database_level`) changing the
database opens a new session; on MySQL and MariaDB the worker runs
`SessionCommand::UseDatabase`. Metadata requests, the cache and the tree nodes are keyed
by `MetaKey` (connection, database), and the Databases tree runs one metadata worker per
key.

### Production checks and error positions

Before a run on a production connection, the app classifies every statement with
`sql::safety::destructive` (on tokens; `DELETE`/`UPDATE` without a `WHERE` at their own
depth, `DROP`, `TRUNCATE`, through CTEs and `EXPLAIN ANALYZE`) and opens
`Modal::ConfirmDestructive` when one matches. Each statement of a run carries its byte
offset in the buffer (`Started`), and `Failed` carries the error position relative to the
statement: PostgreSQL's `position`, MySQL's `at line N`, SQLite's `sqlite3_error_offset`
(best effort). The history stores both (with the database), and "go to the error" maps
them back to the buffer, or searches for the statement when the text moved.

## Completion (M6)

Autocomplete is split so that the hard part is a pure function and everything with I/O
or timing lives in the app. The design is in
[`docs/superpowers/specs/2026-12-02-m6-autocomplete-snippets-design.md`](superpowers/specs/2026-12-02-m6-autocomplete-snippets-design.md).
The MongoDB shell has its own pure analyzer, `mongo::complete`, over the same `Catalog`
and list types; see [MongoDB (stage 2b)](#mongodb-stage-2b) and, for fields and operators,
[MongoDB (stage 4)](#mongodb-stage-4).

### `sql::complete`: the core

No UI, no I/O, no async. The flow for one list:

1. `app::completion` copies the statement under the cursor (`statement_at`) and calls
   `analyze(text, cursor, dialect)`, which makes one linear pass over the lexer's tokens
   and returns a `Context`: the `ContextKind` (a table, a column, a column of one
   qualifier, a join target, an `ON` condition, a keyword position, …), the typed
   `Prefix` (with its quote and the bytes it replaces) and the `Scope`: the tables,
   CTEs, derived tables and aliases visible at the cursor, per subquery level.
2. `complete(&Request)` takes that context, a `metadata::Catalog`, the `SnippetStore`,
   the dialect, the keyword case and whether the user asked (`Ctrl+Space`), and returns
   a `Completion`: at most `MAX_ITEMS` (200) ranked `Item`s plus a `MetaStatus` (ready,
   loading, needs login, failed).
3. Candidates are gathered per `ContextKind`, matched with `fuzzy::Matcher` and ranked in
   bands: foreign-key `JOIN` clauses (`sql::complete::joins`, which also generates
   aliases through `sql::complete::alias`), aliases and columns of the tables in the
   query, search-path tables, snippets, functions, keywords, then columns of other
   tables (word-start prefix match on pre-folded names, so it stays fast on a huge
   catalog). `sql::complete::dialect` holds the per-dialect keyword, function and
   reserved-word lists and the quoting rules (`needs_quotes`, `quote_ident`). On MySQL
   the reserved list is the union of MySQL 8.4 and MariaDB.
4. Accepting an item calls `replace_range` (what `Enter` and `Tab` replace) and
   `render_insertion` (the text to write: quoted if needed, `alias.col` when the column
   is ambiguous, a whole `JOIN` clause, a snippet body).

*Why our own analyzer and not a SQL parser.* The statement being completed is almost
always invalid (that is why you want completion), and the three dialects differ. A real
parser either rejects it or needs error recovery tuned per dialect. The analyzer only has
to answer "what kind of name fits here, and which tables are in scope", reading tokens
with a handful of keyword rules, so it never fails, never panics, is linear, and a
construct it does not know yields no suggestions instead of an error. The price is that
exotic syntax is simply not understood (see [Known limitations](en/reference/limitations.md)).

A budget test, `tests/complete_bench.rs` (`#[ignore]`), keeps one list at 5 ms or less on
a catalog of 10,000 tables with 20 columns each (release build).

### Metadata: `Catalog`, generations and quiet loads

`metadata::MetadataCache` is shared with the Databases tree. Each `MetaKey` has a
generation: `SessionCommand::LoadMetadata { generation, request }` carries it to the
worker, which only echoes it in `SessionEvent::Metadata`, and `MetadataCache::apply`
drops an answer older than the key's generation (a reload that overtook it). `refresh`
starts a new generation while keeping the data until the new answers replace it.
Per-schema `LoadState` (`Pending`, `Loaded`, `NeedsLogin`, `Failed`) is what the list
footer shows. `metadata::Catalog` is a cheap, copyable, read-only view of one key plus
the effective search path; indexes (tables by name, foreign keys by source table,
distinct column names folded for matching) are built when an answer arrives, not when
the list is computed. On MySQL and MariaDB the app supplies the search path from the tab
(`session_database`, else the picked database).

`app::completion::meta` drives the loads. A `Trigger` says who asked:

- `Implicit` (a tab activated or restored, its session connected): a *quiet*
  load. `ConnectContext` has `interactive: bool`; with `false` a connection with an SSH
  block uses `Tunnels::lease_existing`, which returns `SshError::NotEstablished` instead
  of opening a tunnel or asking anything, and a password that is not at hand stops the
  load as `LoadState::NeedsLogin`. Nothing is shown, except the list footer. Reading the
  OS keyring at startup is allowed, so a locked keyring may raise the system's own
  unlock prompt.
- `Explicit` (`Ctrl+Space` on metadata that needs a login or failed, a connection or
  database picked, the palette's "Reload metadata"): the usual password, passphrase and
  host-key dialogs may open, and a connection failure is written once per generation to
  the Output as a warning (`RunStatus::Warning`).

Completion-only background workers are released when no open tab is on their key. A
successful DDL (`StatementKind::Ddl`, `App::after_ddl`) reloads the metadata: at once on
MySQL and MariaDB, where DDL commits implicitly, and on MongoDB, where it runs outside the
transaction, and in manual transaction mode after the Commit, including a typed `COMMIT`
or `END`).

### The editor side: list, marks and snippet sessions

- `editor::completion::CompletionState` is the open list: items, selection, scroll, and
  the metadata status. `ui::completion_popup` draws it below (or above) the cursor,
  30 to 60 columns wide, 10 rows visible.
- Typing arms a timer: `App::next_wakeup()` tells the main loop when to wake and
  `App::poll_timers(now)` opens the list once `auto_open_delay_ms` passed without
  another key. Tests call `poll_timers` with a future instant, so no test sleeps.
- `Buffer` has marks (`add_mark`, `mark`, `remove_mark`) with a gravity at each end; they
  follow edits at the only two places that touch the rope (`edit` and `apply_swap`).
- `editor::snippet::SnippetSession` holds each placeholder as a pair of marks, walks them
  with `Tab`/`Shift+Tab`, copies what is typed in the active placeholder into its mirrors
  (`$1` used twice copies the first occurrence's text) and holds one undo group from the
  expansion to the end, so `u` / `Ctrl+Z` undo the snippet with what was typed in it. A
  tab has at most one session (`ActiveSnippet`); it ends on `Esc`, when the cursor leaves
  its area, on undo past the expansion or on a tab switch.
- `snippets` parses bodies (`$N`, `${N:default}`, `$0`, nested defaults, escapes),
  instantiates them with the line's indentation and keeps `SnippetStore`: the built-ins
  plus the user's `snippets.toml`. A user snippet with the same prefix replaces the
  built-in only in the dialects it lists. A bad file keeps the built-ins and records a
  warning in the Output. Descriptions are localized when the store is built, at startup.

### Vim and `RecKey`

Vim's `.` replays what the last change recorded. That used to be a `Vec<KeyEvent>`; an
accepted completion item or a snippet filled in is not a key, so the record is a
`Vec<RecKey>`: `RecKey::Key(KeyEvent)` is replayed through the engine, and
`RecKey::Edit { before, after, text, cursor }` replaces `before` chars before the cursor
and `after` after it with `text`. Accepting an item records one `Edit`. During a snippet
session the keys are not recorded, and at its end one `Edit` records the final text; the
key that took the cursor out of the snippet is recorded after it, so `.` does both in the
order they happened.

### Keys

`app::completion::keys` gives keys to the open list first, then to the snippet session,
then to the opening keys (`Ctrl+Space`/`Ctrl+@`, and `Ctrl+N`/`Ctrl+P` in vim's insert
mode), then to `Tab` after a snippet prefix, and only then to the keymap. This works in
the standard keymap and in vim's insert mode, never in normal or visual mode.

## EXPLAIN and formatting (M7)

The design is in
[`docs/superpowers/specs/2026-12-03-m7-explain-formatacao-design.md`](superpowers/specs/2026-12-03-m7-explain-formatacao-design.md)
(its section 10 lists what changed while implementing it). Both halves keep the hard part
pure: `plan` and `format` take text and return values, and everything with I/O or timing
sits in the driver, the worker and the app.

### `Session::explain` and the worker's `Explain`

`Session::explain(sql, analyze)` returns a `RawPlan { format, text, analyzed, notes }`:
the form the database offers (PostgreSQL `FORMAT JSON`, MySQL `FORMAT=TREE`, MariaDB
`FORMAT=JSON`, SQLite's `EXPLAIN QUERY PLAN` rows; the version picks the form, so the
worker and the app know no versions) and notes as enums (`PlanNote::NoAnalyze`, `NoTree`,
`Unreadable`; the UI translates them). With `analyze`, the driver runs the statement inside a
transaction, or inside the `dbtui_explain` savepoint when the tab has a transaction open,
and undoes it on every exit: success, a server error and cancellation (a cancel that
lands on the undo itself is retried, and a cancelled `RELEASE` goes back to the savepoint
first, since on PostgreSQL the cancel aborted the transaction). On PostgreSQL the session
holds a `net::SendGate` while it opens the wrapper and while it undoes it: a cancel request
made then sends nothing (it completes when the gate is released, so the worker's cancel
deadline still applies), and the driver, having released the gate, skips the EXPLAIN
statement when a request came in meanwhile (`gated_explain` documents the ordering). So no
cancel reaches the opening savepoint, and no new one is sent during the undo; a signal
already in flight when the undo starts can still land on its `ROLLBACK TO`, `RELEASE` or
`ROLLBACK`, which the undo retries once, as above. The session's cancel flag is cleared
only when the worker makes the statement's cancel handle (after the previous statement's
requests completed), never by the statement itself, so a request made before the driver's
call first runs still counts (`net::side_cancel` documents the flag's lifecycle). The driver's
transaction tracker does not see these internal statements, so the state afterwards is the
state before. The error position the server reports is shifted back by the prefix the
driver added (`EXPLAIN (FORMAT JSON) `), and a position inside the prefix is dropped.
When MySQL has no tree for a statement (`<not executable by iterator executor>`, for a
single-table `UPDATE` or `DELETE`), the driver asks for `EXPLAIN FORMAT=JSON` inside the
same undo and returns that estimate (`MysqlJson`, never analyzed).
MySQL and MariaDB cannot undo writes to non-transactional tables (MyISAM, MEMORY); the app
says so before running. MongoDB undoes nothing, because there an explain only reads: see
[MongoDB (stage 4)](#mongodb-stage-4).

`SessionCommand::Explain { run_id, statements, analyze }` is a run like `Execute`: both
become one run request (`RunKind::Query` or `RunKind::Explain { analyze }`, which
`Abort::Supersede` carries), so superseding, `F9` and the cancel machinery are shared. For
each statement the worker emits `Started`, `SessionEvent::Plan { run_id, index, plan }` and
`Done` (an `ExecSummary` of kind `StatementKind::Explain`, which only the worker produces
and the history stores as `explain`) or `Failed`. The text is converted by `plan::parse`
in the worker task, never on the UI thread. Since cancelling an EXPLAIN leaves an open
transaction as it was, a new run over a running EXPLAIN (`EditorTab::runs_explain`, from
the pending run's `RunKind`) does not ask the `RerunAbortsTx` question. The app decides
whether the explained statement writes (the rule of the ANALYZE confirmation) when it
makes the Plan tab (`PlanTab::writes`), and the title says `ANALYZE undone` only then.

### `plan`

`plan::parse(RawPlan) -> Plan` never fails: an unreadable plan has no `roots`, keeps its raw
text and carries `PlanNote::Unreadable`. A `PlanNode` has an operation, an object, the cost,
estimated and real rows, loops, time and the other attributes (`props`) the database gave;
`PlanNode::self_ms`/`self_cost`, `misestimated` (10x or more) and
`Plan::hottest`/`share` are computed on demand, since plans are small. Each converter was
written against real output captured from the server matrix (`scripts/capture-plans.sh`,
`tests/fixtures/plan/`). MySQL's TREE text is parsed by indentation; the JSON formats
(`MysqlJson`, for servers before 8.0.16) are shown as raw text only.

The Plan tab is a `ResultTab` whose `plan: Option<Box<PlanTab>>` is set (the tree cursor,
the collapsed nodes, the raw-text toggle and the scrolls); `ui::plan_view` draws it in place of
the grid. Its keys belong to `PanelScope::Plan`, which takes precedence over
`PanelScope::Result` while the shown tab has a plan.

### `format`

`format::format(src, dialect, &FormatOptions) -> FormatOutcome` goes in four steps:
`sql::lexer` tokens; `split_statements`; for each supported statement `structure` builds a
shallow tree (statements, clauses, comma lists, parenthesis groups, `AND`/`OR` conditions,
`CASE`, and the window and ordered-aggregate clauses inside a call), and `layout` turns it
into a Wadler/Oppen document that tries the one-line form of each group and breaks only
what does not fit in `max_line_length`; finally `guard` lexes the output again and compares
it with the input. Anything that is not recognized is a run of atoms that never breaks.

The guard is the contract: the non-whitespace tokens must be identical in kind and text
(keywords compared without case, and so are the names inside a keyword phrase of the
input, `TIME` of `WITH TIME ZONE`), and the statement count and each statement's tokens
must match. A statement that fails stays as it was, and so do the statements the formatter
does not support (including compound `CREATE … BEGIN … END` bodies, which `format` keeps
verbatim); both count as skipped. `keyword_case` only touches `TokenKind::Keyword` tokens
that are not in a name position, and the words of a phrase from `format::phrases` (a
data table: `WITH TIME ZONE`, `LOCK IN SHARE MODE`, `TRUE`…), recognized by their token
sequence outside name positions (no phrase of more than one word starts right after a
`,`). Table names and aliases are name positions, also after a `,` of a table list and
after `STRAIGHT_JOIN` (MySQL's can be case-sensitive). A keyword that is not reserved
(`sql::keywords`) keeps its case where the tree shows a column (a column list, a bare
`SELECT`/`ORDER BY` item, a `SET` target); the completion analyzer reads such keywords as
names too. `format::map_offset` carries the cursor over to the same token. The app side
(`app::format`) picks the lines (the whole file, or the lines a selection touches, or the
lines a vim `=` gives; a range whose first line starts inside a string or comment, per
`TokenCache::line_start_state`, is refused), reads the settings (`.editorconfig`, then
`[format]` of `config.toml`), formats on the UI thread (10,000 lines take about 50 ms in
release; `tests/format_bench.rs`), replaces only the changed span as one undo group and
resets the vim and snippet state. `Action::Format` has global scope like `Run` and
`Explain`; in vim, `=` is `Operator::Format` and reports `VimOutcome::Format { lines }`,
and the app applies it.

### `TokenCache`

The editor used to lex the whole buffer for every key. `editor::tokens::TokenCache`
(a field of `EditorTab`, next to the buffer) keeps, for each line, the lexer's state at its
start (`lang::LexState`, from `tokenize_from`) and the line's tokens. `Buffer::changed_since`
(a ring of the lowest line touched by the last 64 versions, `Everything` outside it) and
`Buffer::unchanged_tail_since` tell where an edit starts and where the old lines resume;
`Buffer::instance` detects a swapped buffer. `sync` lexes again from the first changed line
and stops at the first line past the edit that starts in the state it had before, so a
key in a 10,000-line file lexes one line (opening a string or a comment lexes up to where
it closes). The view's highlighting, "statement under the cursor" and the completion
window (`TokenCache::segments_around`) all read it and none tokenizes the buffer itself; the
app calls `EditorTab::sync_tokens` before drawing and before using it, with one language
for everyone (`App::language_of`). The budget, a key in 10,000 lines in 1 ms, is checked by
`tests/editor_bench.rs` (about 60 microseconds median in release).

## SSH tunnels (M5)

A connection with an `ssh` block reaches its database through an SSH tunnel that databasetui
opens itself, on `russh` (no `ssh` binary, except to run a `ProxyCommand`). Everything
lives under `src/ssh/`.

- **`Tunnels` and `TunnelLease`.** The app owns one `Tunnels`. `Tunnels::lease` returns a
  `TunnelLease` for a key made of the connection id, its `ssh` block and the database host
  and port; the lease gives the path of a private Unix socket. The driver connects to that
  socket as if it were the server (for PostgreSQL the file is named `.s.PGSQL.<port>`; MySQL
  takes a socket path), and every connection to it is forwarded over its own `direct-tcpip`
  channel to the database host and port. A tunnel closes a minute after its last lease is
  dropped, at once on shutdown, and when its SSH connection ends (the lease then says why,
  and the session reports `ConnectionLost` with `SSH tunnel dropped: …`, so the next run
  reconnects).
- **Private socket.** The sockets live in `$XDG_RUNTIME_DIR/databasetui/` (else
  `<tmp>/databasetui-<uid>/`, or `/tmp/…` when the path would be too long), a directory
  `0700` that must belong to the user, one `0700` subdirectory per tunnel and process, the
  socket `0600`. Directories of processes that no longer run are removed at startup, and
  the tunnel's own directory when it closes.
- **Single flight.** Concurrent leases for one key wait for the same establishment, which
  runs in a task of its own: one login, each question asked once, the same error for all.
  When every waiter gives up, the establishment stops and leaves nothing behind.
- **Hops.** `ssh::hop::chain` plans the chain from the resolved host (`ProxyJump`, or a
  `ProxyCommand` whose stdin and stdout carry the SSH stream, started with `sh -c`) and logs
  in hop by hop over the previous hop's channel; a `Deadline` bounds each network stage and
  stops counting while a question waits for the user.
- **Live questions.** Passphrases, passwords, keyboard-interactive answers and unknown host
  keys go through the `Prompter` trait. The app's `UiPrompter` turns each into a modal and
  waits for the answer in the task, never on the UI thread; a refusal is a `Declined` error
  (not a failure) and a wrong answer asks again. Test connection has its own scratch
  `Tunnels` with its own session-only trust that closes at once.
- **`SshEnv`.** The home directory, user, config paths, `SSH_AUTH_SOCK` and runtime
  directory are read once in `main` and injected; no library code reads `HOME`,
  `SSH_AUTH_SOCK` or `~/.ssh`, so tests use temporary directories (or a fake `HOME`).
- **Why `config` and `known_hosts` are ours.** No crate resolves `ssh_config` the way
  OpenSSH does (`Host`/`Match`, `Include`, tokens, precedence) or reads `known_hosts` with
  hashed names and `@revoked`, and a changed key must be reported with the file and line.
  `ssh::config::resolve` is a pure function `(alias, overrides, &SshEnv) -> ResolvedHost`
  with warnings; `ssh::known_hosts` answers `Trusted`, `Unknown`, `Changed` or `Revoked`
  and appends new keys with one `O_APPEND` write.
- **`ConnectContext`.** `db::open_session` takes a `ConnectContext` (secrets, tunnels,
  prompter, progress callback) instead of loose arguments. It leases the tunnel (reporting
  `ConnectStage::Ssh` per hop, then `Database`), points the driver at the socket and wraps
  a connect failure through a live tunnel in `DbError::Ssh`. The worker, exports and Test
  connection all connect through it.
- **Secrets.** SSH passwords and passphrases follow the connection's `ssh.secrets` mode;
  only last-hop secrets reach the keyring, those of intermediate hops stay in memory, and
  keyboard-interactive answers are never kept (see [SECURITY](../SECURITY.md)).

## MongoDB (stage 2a)

A MongoDB connection (`DriverKind::Mongodb`) speaks the JavaScript of the MongoDB shell
(`Language::MongoShell`) instead of SQL. The text side is `mongo` (pure); the rest is
`db::mongo`. This section is what stage 2a built, connecting and reading; writing is in
[MongoDB (stage 3)](#mongodb-stage-3).

- **One engine thread per session.** `db::mongo::engine::Engine` is an OS thread whose
  stack is the configured JavaScript stack plus 7 MiB. It owns the QuickJS-ng runtime and
  context (`rquickjs`; neither is `Send`) and takes requests over a channel, so
  `Session: Send` asks nothing of the engine. It starts with the session's first
  `execute`: a metadata session never has one. The context lives with the tab, so a
  variable a statement defines is there for the next one (top-level `const`/`let` become
  `var` of the same length, and a top-level `class X` becomes `var X = class X` (error
  positions mapped back), or running the same statement again would fail with
  "redeclaration"). The shell API is synchronous like the official shell: its host
  functions run backend calls on the session's tokio runtime with `Handle::block_on`,
  which is allowed because the engine thread is not a runtime worker. Limits: by default
  256 MiB of heap and 1 MiB of QuickJS stack, set in `[mongodb]` (`memory_limit_mb`,
  `stack_limit_kb`); the conversions between JavaScript and BSON stop at 100 levels of
  nesting and 16 MiB, and look at the interrupter every 1024 values, so a cyclic or huge
  value is an error of the statement, never a stack overflow of the app. Dropping the
  engine interrupts every generation and closes the channel without joining the thread,
  which would block a tokio worker.
- **Prelude and barrier.** `engine/prelude.js` builds `db`, collections and cursors
  (`Proxy`s that answer an unknown method with the list of the real ones) and the BSON
  constructors over one frozen host object, `__dbtui`, of plain Rust functions. User code
  can tamper with everything the prelude defines, so no check lives there. The barrier is in
  the Rust host functions (`engine::shell`): the arguments become BSON once, the operation
  is classified from that BSON (`db::mongo::barrier`: `Read`, `Write`, `Destructive`,
  `Admin`; failing closed, `runCommand` by its first key), the session's `Policy` decides
  (see [MongoDB (stage 3)](#mongodb-stage-3)) and only then is the same BSON sent. A refusal
  (`DbError::OpRefused`) is kept by the engine and thrown as an `InternalError`, which
  QuickJS-ng makes uncatchable; every host function first rethrows a kept error, and a kept
  error wins over the statement's value. QuickJS-ng still drops that error in a few paths (a
  `Promise` executor, the resumption of an async generator, the job of a thenable), so the
  guarantee is: no I/O after a refusal, and the statement's result is the refusal; plain
  JavaScript may run until the next interrupt check or allocation. From the second time the
  interrupt handler stops the statement, the engine alternates the heap limit between 1 byte
  and normal, so cancelling and refusing still end the statement on those paths. The state
  of every cursor (filter, options, buffered documents) lives in a Rust table indexed by id:
  changing the JavaScript object never changes what was classified.
- **BSON in JavaScript** (`engine::convert`). Int32 and Double are numbers, Int64 is
  `NumberLong`, dates are `Date`, regular expressions `RegExp`; the other types are objects
  of the prelude's prototypes branded by an own `__bson` property. Any own property
  `__bson`, enumerable or not, is read as a brand, so a document field with that name is
  reserved (it converts as the type its brand names, or fails with a `TypeError`).
- **Final value to results** (`db::mongo::session::MongoSession`). What the statement
  printed goes out first (`SinkMsg::Log`, one entry per `print`/`printjson`, 1 MiB per
  statement), then its final value: a cursor, an array made only of documents or a document
  is a grid with a column per top-level key (`_id` first), sent 100 documents at a time and
  read only as fast as the worker asks; keys first seen in a later batch go out as
  `MoreColumns` (older rows hold `Missing`); any other value is one `result` column, and
  `undefined` no result at all. `db::mongo::convert` turns BSON into `Value` and is the
  single writer of relaxed Extended JSON, in key order (written by hand because
  `serde_json` then sorted keys; since stage 2c it keeps them, see
  [MongoDB (stage 2c)](#mongodb-stage-2c)). Rows leave only after the statement's JavaScript ended
  (`writes_done_before_rows`), so `lang::classify` answering `Select` for every JavaScript
  statement is a paging hint, never a safety signal.
- **Cancellation by generation.** Every `execute` runs under a generation, and every server
  operation it makes carries the comment `dbtui:<tag>:<generation>` (a random tag per
  session). The session owns the `Interrupter` (a `tokio::sync::watch` of the highest
  interrupted generation, there before the engine is, so an early cancel counts); QuickJS's
  interrupt handler, the conversions and the `select!` around every backend call watch it.
  A cancel interrupts the generation: the JavaScript stops, even a loop that never talks to
  the server, and the driver's in-flight future is dropped, so the driver closes that
  connection and the server stops the operation of a client that disconnected
  (`ClientDisconnect`; measured on MongoDB 6.0 and 8.0). Then the session runs
  `$currentOp` and `killOp` for the generation's comment through another connection of its
  own client's pool: the fallback for an operation whose connection was not closed. Without
  the privilege the cancel still frees the engine and says the operation ends by itself
  (`DbError::CancelFailed`). **Watchdog:** when the engine has not answered 3 s after a
  cancel (QuickJS-ng drops the interrupt in a few shapes of code), the session answers
  `Cancelled` and gives the engine up; its thread is detached, and the next statement
  starts a fresh engine and interrupter and says first that earlier variables are gone.
- **Connecting** (`db::mongo::connect`). The string the driver parses
  (`mongo::uri::connection_string`) carries no credential and no TLS option; the
  credential (source: `auth_source`, else a `mongodb+srv://` TXT record's `authSource`,
  else the connection's database, else `admin`), the replica set and TLS go into the
  driver's `ClientOptions`. The driver, without OpenSSL, reads extra roots only from a
  file, so verified TLS writes one PEM with the system's roots (`rustls-native-certs`) plus
  the connection's `tls_ca`, mode `0600`, in the private directory of the SSH sockets,
  named `mongo-ca-<16 hex digits of its SHA-256>.pem`, and passes it as `tlsCAFile`. The
  `mongodb` crate is pinned to 3.10.x, whose `rustls-tls` uses `ring`
  (see [CONTRIBUTING](../CONTRIBUTING.md#the-mongodb-driver-version)).
- **SSH: the SOCKS5 front.** The driver never runs TLS over a Unix socket, but it does run
  TLS with the destination's host name through a SOCKS5 proxy. So a tunnel lease gets a
  front (`ssh::tunnel::socks::SocksFront`): `127.0.0.1`, an ephemeral port, random
  username and password per lease (the port, unlike the private socket, is visible to every
  user), `CONNECT` only to the connection's host and port, each connection forwarded to the
  lease's socket. The driver connects through it with `directConnection=true`, and TLS
  stays end to end: the certificate is checked against the database's own host name, not
  the local end.
- **`MongoBackend` and the fake document server.** The engine and the session do all I/O
  through the `db::mongo::backend::MongoBackend` trait (cursors for `find` and `aggregate`,
  the counts, `distinct`, the listings, `runCommand` once the barrier said `Read`, `write`
  for everything else, the transaction's begin, commit and abort, and `kill_ops`).
  `db::mongo::client` implements it over the official driver's `Client`; `db::testing` has a
  fake document server (`FakeDocs`, `register_fake_docs`) that runs the engine, the barrier
  and cancelling without Docker, and `tests/net_mongo*.rs` run against MongoDB 6.0 and 8.0.

## MongoDB (stage 2b)

Stage 2b browses: the Databases tree and `describe_table` show each collection's fields,
inferred from a sample of its documents, and its indexes; the editor completes collections,
methods and databases; `config.toml` gets a `[mongodb]` table.

- **The sample** (`db::mongo::session`). A collection's fields come from an `aggregate` with
  a single `$sample` stage of `sample_size` documents, opened through the same
  `MongoBackend::open_cursor` the shell uses (the trait has no new method), with a
  `maxTimeMS` of 15 s so a heavy view cannot hold the metadata worker, and read 16
  documents at a time, each batch added to the inference and let go. Every operation the
  session makes on its own, outside JavaScript (`listDatabases`, `listCollections`,
  `listIndexes` and the sample), first goes through `Policy::check` with the class
  `barrier::class_of` gives it, before any I/O: the shell and the session follow one rule.
  `schema_columns` samples every collection and view of the database, in name order, in a
  `tokio::task::JoinSet` with at most 4 in flight. A collection whose sample fails with a
  query error (a broken view) is listed without fields and the rest of the database still
  is; any other error (a lost connection, a cancel) aborts the answer.
- **Inference** (`db::mongo::structure::Inference`). A path joins document keys with `.` and
  marks the elements of an array of documents with `[]` (`items[].sku`). Its level is the
  number of names in it (`[]` does not count) and the deepest listed is 3
  (`MAX_PATH_DEPTH`): `a.b.c` is listed, its children are not. Only arrays walk their
  elements, and only the elements that are documents; an array inside an array stays
  `array`. The type is the union of the names `convert::bson_type_name` gives (those of the
  grid) in the order seen, joined by `|`, with `null` always last (`string|null`). A field
  is `nullable` when it was seen `null`, when it appeared fewer times than its parent (at the
  top level, the sampled documents; below `a.`, the times `a` appeared with any type, `null`
  included; below `a[].`, the elements seen in the arrays `a`), or when its parent is
  nullable: it does not always reach a value. `_id` comes first, the rest in the order
  seen, each nested path right after its parent; `primary_key` is set only on `_id`. Every
  walk is bounded: the first 100 elements of each array (`ARRAY_SCAN`) and at most 1000
  paths per collection (`MAX_FIELDS`; later ones are ignored), so a huge or deeply nested
  document costs no more than those limits. Keys are joined as they are, so a key that holds
  a dot (`"a.b"`) has the same name as the nested path `a` → `b`.
- **`describe_table`, views and indexes.** The kind (collection or view) comes from
  `listCollections` (`system.*` hidden); a name that is not there is a query error. A view
  gets no `listIndexes` (the server refuses it on a view, code 166) and answers no indexes.
  Any other error of the sample or of the indexes fails the description, and the tree shows
  it on the node. `structure::indexes` turns `listIndexes` into `IndexInfo`s, which gained
  `ttl_seconds` and `partial` (the SQL drivers fill them with `..Default::default()`): the
  columns follow the index's `key` (`a` ascending, `a -1` descending, `a 2dsphere`,
  `a hashed`, ...); a text index lists the fields of its `weights` as `a text` in place of
  `_fts` and `_ftsx`; `ttl_seconds` comes from `expireAfterSeconds`; `_id_` is unique. Since
  stage 2c the CLI and MCP output show them too.
- **The tree** (`ui::db_tree`). A collection has two folders, fields and indexes, and no
  keys folder (a collection has no foreign keys, and `_id` already shows with 🔑 among the
  fields). The fields come from the node's own `describe_table`, never from
  `MetadataCache` columns. An index row is `name (columns)` followed by `unique`,
  `TTL {secs}s` and `partial`, in that order. Field and index rows wider than the panel
  are cut at its edge, as SQL rows are.
- **Autocomplete** (`mongo::complete`, pure). `app::completion` asks
  `mongo::complete::analyze` for the context at the cursor and `mongo::complete::complete`
  for the list, over the same `metadata::Catalog` as SQL and with the list types of
  `sql::complete` (`Completion`, `Item`, `ItemKind`, `Insertion`, `MetaStatus`,
  `MAX_ITEMS`). `analyze` reads the statement's tokens up to the cursor and answers a
  `Want`: global names (`db`, the shell's functions and, at a statement start, `use` and
  `show`); after `db.` or `db.getSiblingDB("x").`, collections and database methods (those
  of `x` loaded quietly); after a collection (`db.c.`, `db.getCollection("x").`,
  `db["x"].`, `db.a.b.`), collection methods; after a call that returns a cursor (`find`,
  `aggregate` and the cursor methods that chain), that cursor's methods (no `sort`,
  `limit`, `skip` or `project` on an aggregation cursor); after any other call
  (`findOne().`), nothing; after `use `, databases; after `show `, its four words. Inside
  a string, comment, regular expression or template text, and inside the arguments of
  `getCollection`/`getSiblingDB`, nothing. The method lists are `mongo::methods`, the
  same lists the engine's "not a method" error shows, checked against the prelude by a
  test. A collection name is written as it is only when the prelude's proxy resolves it to
  that collection (every segment between dots a JavaScript name, the first not a database
  method, none after it a collection method, none `then`, `toString`, `toJSON` or
  `valueOf`); otherwise as `getCollection("<name>")`. The metadata key of a MongoDB tab
  always names a database: the pending `use`, else the session's, else the one picked,
  else the connection's, else `test` (`db::mongo::DEFAULT_DATABASE`, where the shell's `db`
  points). `App::catalog_from_tab` is the one place that says which kinds take their
  catalog from the tab (MySQL, MariaDB and MongoDB). A MongoDB key is marked with
  `MetadataCache::set_tables_only`: only the collection names load (`Tables`), never
  `Columns` or `ForeignKeys`, so opening a tab never samples a database. Inside the arguments
  of the other calls, stage 4 offers fields and operators.
- **Only the cursor's statement is read** (`mongo::starts::StatementStarts`, one per editor
  tab). In the MongoDB shell the token cache gives the whole buffer as the completion
  window, and `analyze` from the buffer's start costs about 15 ms per key in 10,000 lines;
  splitting the buffer on every key would cost about 7.5 ms. So a tab keeps the statement
  starts with the text they were found in. The next analysis finds the first changed byte
  with a common-prefix compare and keeps the starts whose first token of code (plus a few
  bytes the lexer may read past it) ends before that byte: the splitter is a forward scan
  that decides where a statement ends by looking one token past it, so such a start is
  still a start. `analyze` gets the text from the last start kept before the cursor, and
  only the text from there to the cursor is split again; with no start kept, the text up
  to the cursor is split once. A test compares the incremental start with a full split
  after edits inside comments, strings, templates and before the cursor, and
  `tests/complete_bench.rs` holds the shell to the SQL budget (5 ms per list, a script of
  10,000 lines, `db.` over 10,000 collections, release build).
- **`[mongodb]`** (`config::settings::MongoSettings`: `sample_size`, `memory_limit_mb`,
  `stack_limit_kb`), read leniently like `[execution]`: a bad value warns and keeps its
  default, unknown keys are ignored. It travels `Settings` → `App` → `ConnectContext` →
  `ConnectTarget` → `MongoSession`, which keeps the sample size and gives its engine
  `EngineLimits`. The CLI and the MCP read `[mongodb]` since stage 2c.
- **The SOCKS5 front belongs to the `DriverBackend`**, not to the session: `connect::open`
  hands it to the backend, which lives while any clone of the `Arc<dyn MongoBackend>` does
  (the engine, the `CancelHandle`), so a `killOp` never goes out through a closed port. A
  script the watchdog gave up keeps its clone, and with it the front and the tunnel's
  lease, until it ends or the process exits.
- **CA bundle leftovers.** `ssh::tunnel::socket::remove_ca_leftovers` removes
  `mongo-ca-<16 hex>.pem.<pid>-<n>.tmp` files of processes that no longer run and bundles
  not modified for more than 24 hours. It runs once per process from `connect::open`,
  before the bundle is written, and with the tunnels' own cleanup (`remove_leftovers`);
  reusing a bundle renews its modification time.
- **Shell text.** `do … while (x)` is one statement: a `while` after a `;` or a line break
  continues the statement when it closes a `do` still open outside every bracket
  (`a(); while (x) {}` stays two). The shell's host functions borrow the converted
  arguments (`Shape<'a>`, `Call<'a>`): only the documents of a list are copied, never the
  whole array.

## MongoDB (stage 2c)

Stage 2c opens MongoDB connections from the command line and the MCP server, and writes
Extended JSON wherever results leave as JSON.

- **Access** (`headless::access::decide_in`). SQL goes to `decide` as before; a MongoDB
  script is `Rejected` when `mongo::split_statements` finds no statement, `Plan::Write` when
  the flags allow writing on that connection (`--write`, and `--allow-production` too on
  production) and `Plan::ReadOnly` otherwise. Nothing here reads the script: the plan only
  chooses the session's `Policy`, and the barrier refuses in the middle of the script.
  `CliError::from_db` turns that `DbError::OpRefused` into the code: `read_only`,
  `destructive` or `rejected` (administrative), and `headless::access::refused` makes a
  `read_only` that only lacks `--allow-production` a `production`.
- **Scripts** (`headless::run::execute_on` → `headless::script::run_script`). The script is split with
  `mongo::split_statements` and each range runs with `session.execute` on the same session,
  in order. A statement before the last keeps its log and drops its result at the first
  `Columns` or `Rows` (it runs on a channel of capacity 1 whose receiver is then dropped:
  the session sees the channel closed and closes its cursor after a few batches); the last runs as a SQL query does, within the row
  limit. The log of all the statements is summed and cut at `LOG_LIMIT` (1 MiB) with the
  `MongoOutputCut` line; `elapsed` is the whole script's, `summary` the last statement's.
  The first failing statement stops the script, and its error keeps the log so far
  (`CliError::log`) and, when the database gave a position, the line and column in the
  whole script. The deadline and the interrupt hold for the whole script.
- **A fresh context per call** (`Session::reset_context`, empty for SQL, forwarded by
  `db::net::Tunneled`). `MongoSession` interrupts and drops its engine, goes back to the
  connection's database and forgets that a context was lost (that warning is the TUI's).
  `run_script` calls it at the start and at the end, whatever happened. That is why the MCP
  server's cached session (`mcp::sessions`, keyed by connection and database) stays safe to
  reuse: no variable and no `use` of one call reaches the next, and `describe_table` after
  a `use` still describes in the connection's database. A timeout or an interruption drops
  the cached session, so a script stuck in a loop never holds it.
- **Fronts.** The CLI (`cli::exec`) and the MCP server (`mcp::server`) call the same
  `run::connect`/`execute_on`; `run::split_name` keeps a MongoDB collection name whole
  (`a.b`), the database coming from `-d` or `schema`, and `run::describe` accepts a
  collection without fields. `QueryOutcome::log` becomes the `log` array of the JSON (always
  there for MongoDB, never for SQL), the first line of `jsonl`, the lines above the `table`
  grid or stderr in the other formats. The MCP reply cuts its log to `MAX_LOG_BYTES`
  (16 KiB) before the 64 KiB fit of the rows; `query` and `execute` take `script` as a
  synonym of `sql`, and `list_connections` gives each connection's `language`. `--url`
  parses `mongodb://` and `mongodb+srv://` with `mongo::uri::parse` (one host only).
- **`[mongodb]` without the UI** (`config::settings::MongoSettings::load`). It reads
  `config.toml` as a `toml::Value` and gives only `[mongodb]` to `from_toml`, so the rest of
  the file does not matter; a missing file is the defaults, an unreadable or invalid one the
  defaults and a warning. `headless::mongo_settings` writes the warnings to stderr; the CLI
  reads it only for a MongoDB target, the MCP server once at start, and the value goes in
  `ConnectContext::mongo`.
- **Extended JSON out** (`db::mongo::convert::document_json`, the one writer). The JSON of
  the CLI and of the MCP, and in the TUI the JSON and JSON Lines exports and "Copy as",
  write each MongoDB row as a relaxed Extended JSON document rebuilt from its columns
  (`ExportOptions::documents`): `$oid`, `$date`, `$numberDecimal`, missing fields left out.
  The other formats keep the grid's text.
- **`serde_json` keeps insertion order** (`preserve_order`, its `indexmap` already in the
  tree): documents leave in the server's key order and SQL rows in column order. `Map`
  equality still ignores order.

## MongoDB (stage 3)

Stage 3 writes to MongoDB, from the TUI, the command line and the MCP server.

- **Policies** (`db::mongo::barrier`). `class_at` classifies an operation by its method, its
  arguments and where it goes: any write to `admin`, `config`, `local` or a `system.*`
  collection is `Admin`, an `$out` or `$merge` judged by its target. `Policy::for_target`
  chooses, when the session opens, what each class gets from `Policy::check`:

  | Policy | Session | Write | Destructive | Admin |
  |---|---|---|---|---|
  | `ReadOnly` | the CLI and MCP without permission to write, metadata, exports, the AI agent in Read-only mode | refuse | refuse | refuse |
  | `Free` | a TUI tab | run | run | run |
  | `Ask` | a TUI tab on production | run | ask | ask |
  | `Unattended` | the CLI and MCP with `--write` | run | run | refuse |
  | `UnattendedProduction` | the same on production, with `--allow-production` | run | refuse | refuse |

  Stage 4 adds `Explain` and the two of the AI agent's Free mode.

- **The write path** (`db::mongo::engine::writes`, `bulk`, `ddl`). An operation that is not
  a read goes from `Shared::call` to `Shared::write`, in a fixed order: the refusal, the check
  of the whole call, the question, the I/O. The converted BSON becomes a
  `db::mongo::writes::WriteOp`, and that value is what is shown, sent and counted: no
  JavaScript runs between the question and the sending. `writes::options_of` is the closed
  list of options per operation, so an option nobody reads is an error instead of a silent
  difference. `bulkWrite` is checked whole and then sent as one `WriteOp` per item
  (consecutive `insertOne`s as one `insertMany`), because the driver's own bulk needs a newer
  server. `MongoBackend::write` is the only way to change the server; `run_command` runs only
  what the barrier judged. The reply is a document the prelude marks (`shell.reply`): a
  statement that ends with it prints it to the log, so it opens as text.
- **The question.** `Verdict::Ask` sends an `OpQuestion` (`engine::question`) to the session
  and blocks the engine's thread until the answer, raced against the interrupter. The session
  passes it on as `SinkMsg::Confirm`, the worker as `SessionEvent::ConfirmOp`, and the answer
  returns as `SessionCommand::ConfirmOpAnswer` with the run and the question it is for: an
  answer to another one is ignored. Only a yes runs the operation. A no, a dropped question
  and a channel nobody reads all end the script with `DbError::OpDeclined`, uncatchable like a
  refusal; a cancel wins over any answer. The text comes from the converted arguments, never
  from the script, with control and invisible characters escaped. The worker leaves the wait
  out of `elapsed`.
- **The dialog** (`ui::modal::confirm_op`, `App::sync_op_question`). It opens by itself, maybe
  under the user's fingers, only for the active tab and with no other dialog open. `Enter`
  does nothing. `y`, `n` and the mouse count after `CONFIRM_OP_GRACE` (400 ms) with no key
  since the dialog came into view, and every key it ignores starts that silence again. `y`
  also needs `CONFIRM_OP_Y_GRACE` (1 s) since the last `y` the app received anywhere, since a
  key held down repeats as new presses. `Esc` declines and `F9` cancels at any time. On a
  terminal too small to draw it, it keeps the keys from the editor and takes no yes.
- **Transactions** (`db::mongo::tx::TxControl`). In autocommit each operation goes as it is.
  In manual mode, which `headless::script` asks for and, since stage 4, a tab and the AI
  agent too, an operation a transaction takes opens one: the first of all for a script that
  runs whole, the first write for statements a person sends one at a time (`OpensOn`). A
  write it does not take (`WriteOp::in_tx`: DDL, `$out`, `$merge`, anything in `admin`,
  `config`, `local` or `system.*`; `takes_tx_writes`: capped and time-series collections)
  commits what came before and runs outside; a read it does not take (`reads_in_tx`) runs
  outside and commits nothing. That a transaction takes the writes to a collection is looked
  up once, until one fails; that it does not is looked up before each write, and once for a
  whole `bulkWrite`, which goes to one side. A tab on a production connection is asked
  before such a commit, whatever the class of the operation (`Policy::asks_before_saving`);
  any other tab is not. In both the Output then says, as a warning, which operation did it
  (`Session::saved_by`, `SessionEvent::TxSavedBy`): the worker reports it with the state it
  left as soon as there is a page to show, so that a rollback asked for meanwhile never
  seems to have undone it. Any failure of an operation in it ends it for good, whether the
  script catches the error or not: the server ends it after most errors but not all, and a
  script that goes on must not keep half of what it wrote. A cursor opened in a transaction
  that ended fails and says to use `toArray()`.
- **Closing a transaction** (`db::mongo::client`, `undo` and `outdate`). The driver takes a
  transaction for started once its first operation ends, so an operation dropped halfway
  leaves one the driver would not abort. The backend marks the transaction while an operation
  runs; one found marked is closed with `killSessions`. The first operation may arrive even
  after that and open it again, so a newer transaction in the same session makes the server
  refuse it. The documentation of `outdate` lists when it cannot; the server then ends the
  transaction by itself, in about a minute, and never commits it.
- **Counts** (`Session::write_counts`, `WriteCounts`). `TxControl` counts each write as it
  sends it: started, done, outside the transaction, kept, and whether a commit has no known
  outcome. The log is outside the engine, so it survives one the watchdog gave up. The
  session makes the summary from it (the strongest kind, the documents written),
  `DbError::CancelledAfterWrites`, and the last log lines of a statement that failed: how
  many operations were kept, and (`may_be_partial`) that the one that failed may have
  changed some documents, for the writes whose error does not say how many
  (`WriteOp::may_fail_halfway`). `headless::script` holds both back and writes the script's
  own; the MCP server cuts a long log before them.
- **The headless script** (`headless::script::run_script`). With `Plan::Write` it puts the
  session in manual mode (a standalone server answers `Unsupported`, and the script runs
  without a transaction), runs the statements, commits, and after any failure waits up to
  `STOP_GRACE` (5 s) for the rollback: dropping the session would leave the locks to the
  server's own limit. The deadline and `Ctrl+C` cover the commit. The counts are read after
  the rollback and give `atomic`: absent when nothing was sent or a commit is unknown, else
  whether everything ran in the transaction or, for a failed script, nothing stayed.
- **Runs that were stopped or replaced** (`app::exec::statement_event`). A run the tab no
  longer follows may still have written. When it ends, its history entry gets the final
  status and counts, and the status bar says what it did (`The stopped statement had
  completed: …`); it never touches the results of the run that replaced it.

## MongoDB (stage 4)

Stage 4 brings to MongoDB what the SQL tabs already had: manual transactions, plans, the AI
agent, and fields in autocomplete.

- **The mode of a tab.** `ConnectionConfig::initial_tx_mode` is the same rule for every
  engine. The session finds out whether the server has transactions: from `hello`, not from
  the driver, which goes by the version (`TxSupport`). The answer reaches the app in
  `SessionEvent::Connected` (`manual_tx`, with the lifetime of a transaction in `tx_limit`)
  and stays in `EditorTab::manual_tx`; a server that did not answer is asked again when the
  user asks for the mode. Where a tab wants the manual mode and the server has none
  (`App::lacks_manual_mode`), the indicator says `AUTO` and the status bar gives the reason
  each time the tab connects.
- **The transaction of a tab** (`OpensOn::Write`). The first write opens it, so whoever
  only reads never has one. There are no savepoints, and `TxControl::end_statement` decides
  at the end of each statement: a failure of the statement that opened the transaction
  undoes it, since it holds nothing else; with the work of earlier statements in it, a
  failure of an operation inside it, or the cancel of a statement that wrote in it, makes
  it `TxState::Failed`, for the user to roll back. Everything else (a `throw`, a declined
  question, a failure outside) leaves open a transaction that already held earlier work,
  and undoes one that the same statement opened, like any failure. An operation dropped
  before its end counts as failed. A commit that comes after the app undid the transaction
  fails with the reason instead of succeeding with nothing in it.
- **Reading inside it.** A cancel would end the transaction, so a pending result is released
  with `Release::DrainOnly`. Nobody can tell from a script whether it opens a transaction,
  so the worker asks at the release (`Session::release_handle`), not before the run.
  `SessionCommand::StopReading` ends a run whose rows are enough, waiting for the batch on
  its way: that is how the agent's `max_rows` cuts a script that wrote.
- **The time limit.** The server ends a transaction about a minute after it opens and tells
  nobody. The worker, when it has nothing else to do, sleeps until `Session::tx_check_at`
  (one second after the lifetime, then every 10 s) and calls `Session::check_tx`, which
  reads one document of the collection last written, inside the transaction. An ended one is
  undone and reported with `TxNotice(MongoTxExpired)`, which the app also records in the
  Output: the next key clears the status bar. The check waits 2 s for an answer, and one
  without an answer changes nothing; the server may still be running it, so a commit waits 2
  s for it and then says that it was not sent, with the transaction still open. A pending
  page puts the check off.
- **Plans.** `Session::explain` evaluates the statement under `Policy::Explain`, which refuses
  whatever is not a read and asks nothing, with its reads outside the transaction (a failed
  read inside would end it). It needs a final value that is a cursor nobody read, and sends
  the server's `explain` for it: `queryPlanner`, or `executionStats` for an analyze. An
  execution that failed is an error, although the server answers `ok: 1`. The reply goes as
  `PlanFormat::MongoJson` to the converter `plan::mongo`, whose module documentation lists the
  forms of the reply. The server gives no cost and no estimated rows. `PlanNote::OutsideTx`
  says that the plan does not see an open transaction. `cursor.explain()` of the shell takes
  the same request and returns the document. A pipeline with `$out` or `$merge` has already
  run when somebody calls it, and gets an error that says so.
- **Fields and operators** (`mongo::complete`). `arguments::at` walks back from the cursor to
  the call and reads the path of keys inwards: the method says what the argument is, each key
  what its value is, and a path it does not know offers nothing. `documents` follows a
  pipeline: its collection, or, after a stage that builds new documents, only the fields that
  the stages before the cursor name. The names of stages and operators are in
  `mongo::operators`, checked against what an 8.0 server registers.
- **The sample of the fields** (`App::ensure_fields`). It is the request the tree sends when a
  collection is opened (`MetadataRequest::Table`), on the same metadata worker and in the same
  cache, so there is one per collection and connection, whoever asks first. It reads the
  user's documents, so it is asked only for a collection in the loaded list, never for a name
  half typed, and never while the tab connects or after its session was lost. Typing needs a
  worker already connected; `Ctrl+Space` may start one. What asks again: a DDL statement and
  a reload forget the sample, a connection that comes back retries the ones that stopped for
  want of it, and only `Ctrl+Space` retries one the server refused.
- **The agent's policies.** `Policy::verdict` also takes where the operation runs. In
  `Policy::Agent` a write or a destructive operation inside the transaction runs, since the
  user still commits it, and everything outside it is asked; `Policy::AgentProduction` asks
  about destructive ones inside too. Administrative operations always ask. The place is
  decided before the question (`TxControl::stays_inside`), and `TxControl::write_at` sends the
  operation there or fails, whatever changed meanwhile. In Read-only mode the session has
  `Policy::ReadOnly`; Free mode needs transactions.
- **The agent's question** (`Modal::AiConfirm` with `AiConfirmKind::MongoOp`). The same
  dialog, the same waits and the same lines (`OpNotes`) as a tab's question: that it leaves
  the transaction, that it saves what came before, that the collection is capped. A tab in
  manual mode decides the place before the question as the agent does (`Shared::place`),
  only when it will ask or has something to save; when the type of the collection cannot be
  found out and nothing is open, the operation counts as one outside. Nothing the question
  is about is cut, with two exceptions. The documents of an ordinary insert are summed up:
  how many, their size and the first, its texts past 80 characters cut. And a `bulkWrite`
  asked about for its destructive items shows those and the first insert, and only counts
  the others: they need no question, and in the agent's transaction they can still be rolled
  back. (Outside the transaction, which is asked about for all of them, all but the inserts
  show.) An operation of more than 4,000 characters is an error for the agent, not a
  question. In a tab, where a person wrote the script, the dialog shows the start and says
  that it is a part. The question waits while the AI tab has no focus, and that time does
  not count in `query_timeout`.
- **What was saved.** An agent that repeats a write that did happen is worse than one that
  stops, so three pieces answer one question. `db::journal` is a log the session fills as
  things happen (`Session::write_journal`), readable even when the statement never ends: each
  write, whether it ran inside, its `Outcome`, and the fate of each transaction (`TxFate`).
  `db::mongo::outcome` decides the `Outcome`. `ai::fates` sorts the writes into saved, not
  saved, unknown and waiting, once, for the model and for the user (`app::ai::mongo` keeps
  the stories the model has not heard yet).
- **Why "not saved" needs a shape and a code.** Inside a transaction a failed write shares
  its fate. Outside, an error alone proves little: an operation on many documents may have
  changed some, and an interruption, a change of primary or a time limit may come after the
  write was applied. So `outcome::nothing_changed` asks for both: an operation that cannot
  be half done (`Shape`; `createIndexes`, `dropIndexes` and `collMod` can, on the shards of
  a cluster), and a code that is about what was asked, never about the moment
  (`ABOUT_THE_REQUEST`). Whatever is missing from either list falls on the safe side: nobody
  knows, check the data.
- **Losing the agent's transaction.** There is no savepoint to go back to, so after any
  error or timeout of a statement the app rolls back everything the user had not committed.
  A declined question is not an error for the app: it keeps a transaction that earlier
  statements opened, with what this one wrote in it. One that the declined statement itself
  opened was already undone by the session (`TxControl::settle_statement`).

## MongoDB (stage 5)

Stage 5 runs a `SELECT` on a MongoDB connection. Its design, with what stays different from a
SQL database, is `superpowers/specs/2026-12-23-sql-para-mongo-design.md`; the guide is
`en/guides/mongodb-sql.md`.

- **One way in.** `MongoSession::execute` and `explain` ask `mongo::sql::read` what a statement
  is. A `SELECT` becomes the text of an `aggregate` of the shell (`Translation::js`), and that
  text goes to the engine as a typed one does. So the operation classes, read-only, production,
  transactions, cancel, the row limit and explain are the ones that already existed, and the
  editor, the command line, MCP and the AI agent have SQL with nothing of their own. The history
  keeps what the person wrote.
- **SQL among JavaScript** (`mongo::lexer`). A statement that starts with `SELECT` or `WITH` and a
  blank is read by the SQL lexer with `Dialect::Mongodb`, up to a `;`, a blank line or the end.
  `LexState` carries where the next token stands in its statement (`place`) and the state of an
  open `SELECT` (`select`), so the editor highlights line by line. The splitter follows the
  tokens: highlighting and boundaries come from one decision (`opens_select`), which always gets
  the whole first line. A `--` with a blank after it, where a statement may start, is a comment
  in both languages and belongs to no statement. `script_tests.rs` holds, with a snapshot, that
  scripts with no SQL read as they did before.
- **`Dialect::Mongodb`** is never the dialect of a connection: `Language::sql_dialect` still has
  none for MongoDB, which is what keeps the formatter and the query parameters away. It is only
  how the text of a `SELECT` in a script is read and completed.
- **The translation** (`mongo::sql`), pure. `parse` makes a tree (`ast`) or an `SqlError` with the
  part and its position; `translate` has the stages and their order, chosen so that the server
  can use its indexes; `cond` the conditions, `expr` the values, `group` the aggregates, `join`
  the `$lookup`s, `names` what a name means. What cannot be translated with the same meaning is
  refused, never approximated. `js` is the only place that writes a name or a value of the person
  as JavaScript, and no variant of its tree holds raw text.
- **The logic of `NULL`** (`cond`). The server's `$not` takes "neither true nor false" for true. So
  a condition is never wrapped in one: a `NOT` goes down to the comparisons, and each one has a form
  for when it is true and another for when it is false. (`LIKE` and lists have a `$not` of their
  own, next to a guard that leaves out `NULL`.)
- **Running it** (`db::mongo::session::select`). The text runs in a function whose parameters are
  the shell's own `ObjectId`, `ISODate`, `NumberLong`, `UUID` and `Date`, so a variable of a script
  with one of these names changes nothing; only `db` is the session's. When the `SELECT` says its
  columns, the result has them in that order from the start, and a missing field is `NULL`. An
  error of the engine on this text is ours, and has no position.
- **Notes** (`Translation::notes`, `nothing`). They explain an empty answer: a text compared with a
  field that may be a date or an `ObjectId`, a name between double quotes where a text was meant.
  They go to the log after the rows, only when nothing was found: no rows, or the one row of an
  aggregate when every column whose value over nothing is known has that value. Those of
  `notes_with_rows` go with rows too: a date or a quoted name where a row found does not prove that
  the comparison was read as meant (a `<>`, or in an `OR`, a `CASE`, a `HAVING`…). The result panel
  draws them below the grid.
- **The generated JavaScript** (`app::show_js`). The action opens `commented_script` in a new tab
  of the same connection and database and runs nothing. It is in the palette only on a MongoDB
  tab.
- **Completion** (`sql::complete`, with `candidates/mongodb.rs` and `context/mongodb.rs`).
  `mongo::sql::select_at` finds the `SELECT` of the cursor, and the SQL completion does the rest
  with paths of fields, collections with dots and the samples of stage 4, under the same rules.
  The functions and the reserved words are the lists of the translator (`mongo::sql::words`), and
  a test holds the keywords to it in both directions.
- **The database of the session.** After each statement the session tells the app which database
  `db` points to, whoever changed it. The AI agent's session follows the database chosen in its
  tab, and an approved statement runs only in the database that the question named.
- **Tests.** `tests/net_mongo_sql*.rs` and `tests/net_mongo_select_random.rs` compare the answers
  with SQLite's for the same data, with written and random queries. `tests/docs_mongo_sql.rs`
  translates every example of the guide, and `tests/net_mongo_guide.rs` runs them on real servers.
