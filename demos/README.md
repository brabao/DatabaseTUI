# Demos

Reproducible terminal recordings of databasetui, made with [VHS](https://github.com/charmbracelet/vhs).
Each `<name>.tape` here produces:

- `docs/media/<name>.gif`: for the README and the documentation pages;
- `docs/media/<name>.png`: a still of the most telling moment (poster and screenshot),
  reduced to 256 colors by the script;
- `site/public/media/<name>.webm` and `.mp4`: for the website's home page.

The generated files are committed. Running the script again records the same scenes, not
byte-identical files.

## Recording

```bash
scripts/demos.sh                 # every demo
scripts/demos.sh overview vim    # some of them
```

The script builds the release binary, then records each tape in a fresh demo home: a copy
of [`home/`](home) at `/tmp/demo` (set `DEMO_HOME` to move it) that both `DATABASETUI_HOME`
and `HOME` point at, with the SQLite database of `scripts/demo-db.sh` at `/tmp/demo/shop.db`.
Nothing of your own configuration, connections, keyring, SSH agent or history is read or
written, and `/tmp/demo` is removed at the end.

A tape whose header says `# needs: pg18` gets the `pg18` service of
[`compose.yaml`](../compose.yaml), and one that says `# needs: ssh` also gets `ssh-bastion`:
the script starts them, loads
[`seed/postgres.sql`](seed/postgres.sql) (a `demo` role with the password `demo`, so the
deliberately awkward test password never shows, and a `shop` schema with customers,
products, orders and order items) and takes down at the end the services it started. The
tunnel demo reaches `pg18` through `ssh-bastion` with the test-only key of
[`tests/fixtures/ssh`](../tests/fixtures/ssh/README.md), copied to `~/.ssh/id_ed25519` of
the demo home, and the `bastion` alias of [`home/.ssh/config`](home/.ssh/config). A tape
that says `# needs: mongo` gets the `mongo60` service, loaded with
[`seed/mongo.js`](seed/mongo.js) (a `shop` database with customers and orders), which the
`mongo` connection of the demo home reaches without a password. Every credential that shows
is a public test credential of this repository.

### The AI demo

A tape whose header says `# needs: ai` (the `ai` demo) also gets `pg18`, plus:

- [`seed/ai.sql`](seed/ai.sql): `shop.order_events`, 1,500,000 rows with no index on
  `order_id`, loaded before the tape and dropped after it by
  [`seed/ai-drop.sql`](seed/ai-drop.sql) (also when the recording fails), so no other demo
  shows it;
- [`ai_replay.py`](ai_replay.py), a local server that plays the model's side of the
  conversation from [`ai/index-advice.json`](ai/index-advice.json). The script builds the
  binary with the `demo` feature, the only build that reads `DATABASETUI_DEMO_AI_URL`, points
  it at the server and gives it a fake API key. Release builds never read the variable.

Only what the model says and which tools it calls are scripted. The agent's queries run for
real on `pg18`, and the figures in its answers are filled in from their results
(`capture` and `{{name}}` in the scenario), so every number in the recording is real. The
server also checks the scenario still holds (the first plan is a sequential scan, the second
uses the index) and answers a request that breaks it with HTTP 400, which fails the
recording. The token counts under each answer are estimated from the sizes of what was sent
and streamed. The format is described in `ai_replay.py`; its tests run with
`python3 -m unittest discover -s demos -p '*_test.py'`.

The scenario is written by hand. To use a real conversation instead, record one with a real
key, put the model's replies in the same shape, and replace every figure that depends on the
database with a `capture` and its `{{name}}`.

### The MCP demo

The `mcp` demo shows an AI agent using `databasetui mcp`. The agent on screen is
[`mcp_agent.py`](mcp_agent.py), a small generic MCP client (standard library only, no
product's name or look): the script puts it on the tapes' `PATH` as `agent`, and it starts
the release binary as `databasetui mcp --write` over plain pipes, the way an MCP app does.

As in the AI demo, only the agent's side is scripted, in
[`mcp/orders.json`](mcp/orders.json): what the user types (checked against the tape), which
tools it calls with which SQL, and its answers. The calls go to the real server on the demo
database, and the figures in the answers are filled in from their results (`capture` and
`{{name}}`). A write waits for the `y` the tape types, as an app asks before it runs
`execute`. Its tests, including runs against the debug binary, are in
[`mcp_agent_test.py`](mcp_agent_test.py).

Without a local setup, the **Demos** workflow (`.github/workflows/demos.yml`, run by hand
from the Actions tab, optionally with a list of names) records them on GitHub and uploads
`docs/media/` and `site/public/media/` as an artifact to commit.

## Tools

| Tool | Version used | Install |
|---|---|---|
| VHS | v0.12.2 | `go install github.com/charmbracelet/vhs@v0.12.2` |
| ttyd | 1.7.7 | the static binary of the [`tsl0922/ttyd`](https://github.com/tsl0922/ttyd/releases) releases |
| ffmpeg | 6.1.1 | the system package |
| Chrome or Chromium | any recent | used by VHS (it downloads one when none is installed) |
| JetBrains Mono | 2.304 | the font of the recordings |
| Python | 3.9 or later | runs `keys.py` (standard library only) |
| Docker with Compose | v2.20 or later | only for the PostgreSQL, SSH and MongoDB demos |

## Keys VHS cannot type

VHS types through a browser terminal, which has no function keys, no `Shift`+arrows, no
`Ctrl+PgUp`/`Ctrl+PgDn` and no mouse. The script runs databasetui behind
[`keys.py`](keys.py), which passes everything through and turns `Ctrl+]` followed by a code
into the real key, so the recordings use the documented default keys:

| In the tape | Key |
|---|---|
| `Ctrl+]` then `1` … `9`, `0`, `-`, `=` | `F1` … `F9`, `F10`, `F11`, `F12` |
| `Ctrl+]` then `p` / `n` | `Ctrl+PgUp` / `Ctrl+PgDn` |
| `Ctrl+]` then `g` / `G` | `Ctrl+Home` / `Ctrl+End` |
| `Ctrl+]` then `e` | `End` |
| `Ctrl+]` then `J` / `K` / `H` / `L` | `Shift+↓` / `Shift+↑` / `Shift+←` / `Shift+→` |
| `Ctrl+]` then `j` / `k` / `h` / `l` | `Alt+Shift+↓` / `Alt+Shift+↑` / `Alt+Shift+←` / `Alt+Shift+→` |
| `Ctrl+]` then `F` | `Alt+Shift+F` |
| `Ctrl+]` then `m<action> <col> <row>[ <col> <row>].` | a mouse event at a cell (1-based): `c` click, `C` double click, `s` `Shift`+click, `d` drag to the second cell, `u` / `w` wheel up / down |

The mouse has no pointer on screen: the recording shows what the clicks, drags and wheel
turns do.

## The demos

| Name | Shows | Page | Needs |
|---|---|---|---|
| `overview` | editor, result, autocomplete and `EXPLAIN ANALYZE` | [Overview](../docs/en/overview.md) | pg18 |
| `ai` | the AI agent finds why a query is slow, adds an index in Free mode, measures again; you commit | [AI agent](../docs/en/guides/ai-agent.md) | ai |
| `editor` | tabs, consoles, running the statement under the cursor, saving | [Editor](../docs/en/guides/editor.md) | |
| `results` | result grid, cell viewer, range selection and copy, grid search | [Results](../docs/en/guides/results.md) | pg18 |
| `export` | exporting a result to JSON, then reading the file | [Results](../docs/en/guides/results.md#copy-and-export) | pg18 |
| `connections` | adding and testing a PostgreSQL connection, browsing its schema | [Connections](../docs/en/guides/connections.md) | pg18 |
| `ssh-tunnel` | a connection through a bastion: `~/.ssh/config`, host key, test | [SSH tunnels](../docs/en/guides/ssh-tunnels.md) | ssh |
| `autocomplete` | tables, foreign-key `JOIN` clauses, columns with their types | [Autocomplete and snippets](../docs/en/guides/autocomplete-snippets.md) | pg18 |
| `snippets` | snippets with fields to fill in | [Snippets](../docs/en/guides/autocomplete-snippets.md#snippets) | |
| `explain` | the plan tree, `EXPLAIN ANALYZE`, node details, raw text | [EXPLAIN](../docs/en/guides/explain.md) | pg18 |
| `format` | Format SQL, undo, format again | [Format SQL](../docs/en/guides/format-sql.md) | |
| `transactions` | manual mode, an open transaction, rollback | [Transactions](../docs/en/guides/transactions.md) | pg18 |
| `production` | a production connection and its check before destructive SQL | [Production safety](../docs/en/guides/production-safety.md) | pg18 |
| `find-replace` | find, then replace all | [Editor](../docs/en/guides/editor.md#find-and-replace) | |
| `palette` | the command palette, its fuzzy search and the actions only it has | [Editor](../docs/en/guides/editor.md#command-palette) | |
| `vim` | the vim keymap: search, change, `.`, visual line, yank and put, the leader | [Vim mode](../docs/en/guides/vim-mode.md) | |
| `mouse` | files, tabs, cells, ranges, dividers and the wheel with the mouse | [Mouse](../docs/en/guides/mouse.md) | |
| `themes` | the dark and light palettes and single colors from `config.toml` | [Theme](../docs/en/customization/theme.md) | pg18 |
| `session` | quitting and starting again with the session restored | [Editor](../docs/en/guides/editor.md#session-and-drafts) | |
| `output` | the Output panel, and going to an error from it | [Output and history](../docs/en/guides/output-history.md) | pg18 |
| `cli` | the CLI: the tables of a connection, a query from a file as Markdown, a write refused by the read-only default | [Command line](../docs/en/guides/cli.md) | |
| `mcp` | an AI agent with the MCP server: tables, a query, a write it asks to approve | [MCP server](../docs/en/guides/mcp.md) | |
| `mongodb` | a MongoDB connection: fields and indexes in the tree, a `find` with autocomplete, the grid and the text view, a query from the command line | [MongoDB](../docs/en/guides/mongodb.md) | mongo60 |

## Writing a tape

Start from an existing tape: the header (font, size, colors, outputs) is the same in all of
them. Set up out of sight between `Hide` and `Show` (start databasetui, type the password of
a PostgreSQL connection once, open a file), then show only the feature, at a pace a reader
can follow: `Sleep` after each step that changes the screen, `Escape` before an `Enter`
typed in the editor (it closes the completion list, so `Enter` breaks the line instead of
accepting a suggestion). `Screenshot docs/media/<name>.png` goes at the most telling moment.
Budget: about 3 MB for the GIF and 1.5 MB for each video; if a recording is larger, shorten
it.
