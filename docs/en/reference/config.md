---
title: Configuration
description: Every key of config.toml with its type, default and accepted values, plus snippets.toml and connections.toml.
---

Settings live in `config.toml` in the configuration folder (`~/.config/databasetui/config.toml`
on Linux; see [Files and data](files-and-data.md) for the other systems). All keys are
optional. databasetui writes the file only once: on the first start, when it does not exist,
the [welcome screen](../getting-started/first-steps.md#the-welcome-screen) creates it with
the language, theme, keymap and icons you choose; after that it is only ever read. An invalid
file means the defaults
and a warning in the status bar; a value out of its range counts as invalid, like a value of
the wrong type. The exceptions are `[theme]`, `[keys]` and `[ai]`, where a bad entry shows a warning,
that entry keeps its default and the rest of the file still applies.

## Top level

| Key | Type | Default | Values | Meaning |
|---|---|---|---|---|
| `language` | string | from the environment | `"en"`, `"pt-BR"` | Interface language; without it, `LANG`/`LC_ALL` starting with `pt` selects Portuguese and anything else English (see [Language](../customization/language.md)) |
| `clipboard` | string | `"auto"` | `"auto"`, `"osc52"`, `"system"` | How copies reach the system clipboard: `auto` sends OSC 52 and also fills the system clipboard when a local one is available, `osc52` only sends OSC 52 (works over SSH), `system` only uses the system clipboard (falls back to OSC 52 when unavailable) |
| `keymap` | string | `"standard"` | `"standard"`, `"vim"` | The editor's key scheme (see [Vim mode](../guides/vim-mode.md)) |
| `mouse` | boolean | `true` | `true`, `false` | Whether the mouse acts in the app (see [Mouse](../guides/mouse.md)); `false` leaves it to the terminal (text selection) |
| `buttons` | boolean | `true` | `true`, `false` | Whether clickable buttons are drawn (they also need `mouse = true`); the palette's "Show/hide buttons" flips it for the session |
| `icons` | string | `"emoji"` | `"emoji"`, `"nerd"`, `"none"` | Which icons the trees, tabs and buttons use: `emoji` draws emoji in the trees, the tabs and the editor's header (buttons keep plain Unicode symbols), `nerd` uses Nerd Font glyphs everywhere (needs a Nerd Font in the terminal), `none` draws no icons in the trees and tabs (for terminals that draw emoji at the wrong width); see [Icons](../customization/icons.md) |
| `connect_timeout_secs` | integer | `10` | 1 to 120 | How long opening a network connection may take, in seconds |
| `updates` | string | `"auto"` | `"auto"`, `"notify"`, `"off"` | What the TUI does about new releases: `auto` downloads and installs them in the background over the running binary and asks you to restart, `notify` only says a new release exists, `off` never checks (see [Updates](../getting-started/installation.md#updates)); `databasetui update` works whatever this says |

## `[editor]`

Defaults for consoles and for files without `.editorconfig` rules (see [.editorconfig](#editorconfig)).

| Key | Type | Default | Values | Meaning |
|---|---|---|---|---|
| `indent_style` | string | `"space"` | `"space"`, `"tab"` | Whether the editor indents with spaces or tab characters |
| `indent_size` | integer | `4` | a number of columns | Width of one indent level when indenting with spaces |
| `tab_width` | integer | `indent_size` | a number of columns | Display width of a tab; the indent size when absent |
| `insert_final_newline` | boolean | `false` | `true`, `false` | Ensure a final newline when saving |
| `trim_trailing_whitespace` | boolean | `false` | `true`, `false` | Strip trailing spaces and tabs when saving |

## `[completion]`

How the autocomplete list behaves (see [Autocomplete and snippets](../guides/autocomplete-snippets.md)).

| Key | Type | Default | Values | Meaning |
|---|---|---|---|---|
| `auto_open` | boolean | `true` | `true`, `false` | Whether the list opens by itself while typing |
| `auto_open_delay_ms` | integer | `60` | 0 to 1000 | How long after the last key the list opens by itself, in milliseconds |
| `keyword_case` | string | `"preserve"` | `"preserve"`, `"upper"`, `"lower"` | The case keywords are inserted in |

## `[format]`

How the SQL formatter lays text out (`Ctrl+Alt+L` / `Alt+Shift+F`; see [Format SQL](../guides/format-sql.md)). The indent comes from
`[editor]` and `.editorconfig`.

| Key | Type | Default | Values | Meaning |
|---|---|---|---|---|
| `keyword_case` | string | `"upper"` | `"upper"`, `"lower"`, `"preserve"` | The case of keywords (`preserve` leaves them as written) |
| `lines_between_statements` | integer | `1` | 0 to 2 | Blank lines between statements |
| `max_line_length` | integer | `120` | 40 to 1000 | The width lines wrap at, used when `.editorconfig` has no `max_line_length` |

## `[parameters]`

Which placeholder formats ask for a value when a statement runs (see
[Query parameters](../guides/editor.md#query-parameters)). The formats are `"${}"`, `"#{}"`,
`":name"`, `"$1"` and `"?"`. `#{}` never applies to MySQL and MariaDB, nor `?` to PostgreSQL.

| Key | Type | Default | Values | Meaning |
|---|---|---|---|---|
| `formats` | list of strings | every format | formats | The formats of every engine without a list of its own; `[]` turns parameters off |
| `postgres` | list of strings | `formats` | formats | PostgreSQL's formats, in place of `formats` |
| `mysql` | list of strings | `formats` | formats | MySQL's formats, in place of `formats` |
| `mariadb` | list of strings | `formats` | formats | MariaDB's formats, in place of `formats` |
| `sqlite` | list of strings | `formats` | formats | SQLite's formats, in place of `formats` |

## `[execution]`

What `F5` does with the cursor inside a subquery or a CTE body (see
[Running part of a statement](../guides/editor.md#running-part-of-a-statement)). A bad value
warns and keeps the default.

| Key | Type | Default | Values | Meaning |
|---|---|---|---|---|
| `inside_statement` | string | `"ask"` | `"ask"`, `"smallest"`, `"largest"` | `ask` asks which part to run; `smallest` runs the innermost part; `largest` runs the whole statement, as before, and turns the feature off |

## `[theme]`

Picks a built-in palette and can override single colors; see [Theme](../customization/theme.md)
for the color mode, the notation and the mistakes it reports. A color is `"#rrggbb"` or a number
from 0 to 255 (a palette index). The defaults below are the truecolor values of the `dark` palette
(the `light` palette has its own); the 256-color palette uses its own indices.

| Key | Type | Default | Values | Meaning |
|---|---|---|---|---|
| `name` | string | `"dark"` | `"dark"`, `"light"` | The built-in palette (`light` is for light terminal backgrounds) |
| `colors` | string | `"auto"` | `"auto"`, `"truecolor"`, `"256"` | The color mode; `auto` detects it from `COLORTERM` and `TERM` |
| `accent` | color | `#56b6c2` | `"#rrggbb"` or 0 to 255 | Accent color (titles, active items) |
| `on_accent` | color | `#16181d` | `"#rrggbb"` or 0 to 255 | Text drawn on the accent color (the vim mode label) |
| `border` | color | `#585b63` | `"#rrggbb"` or 0 to 255 | Border of an unfocused panel |
| `border_focused` | color | `#56b6c2` | `"#rrggbb"` or 0 to 255 | Border of the focused panel |
| `text` | color | `#d0d4dc` | `"#rrggbb"` or 0 to 255 | Default foreground |
| `dim` | color | `#8a8f9a` | `"#rrggbb"` or 0 to 255 | De-emphasized foreground (gutter, hints) |
| `keyword` | color | `#7aa2f7` | `"#rrggbb"` or 0 to 255 | SQL keywords |
| `string` | color | `#9ece6a` | `"#rrggbb"` or 0 to 255 | SQL string literals |
| `number` | color | `#ff9e64` | `"#rrggbb"` or 0 to 255 | SQL numeric literals |
| `comment` | color | `#7c8493` | `"#rrggbb"` or 0 to 255 | SQL comments |
| `identifier` | color | `#b4d0f5` | `"#rrggbb"` or 0 to 255 | SQL identifiers |
| `null` | color | `#e06c9f` | `"#rrggbb"` or 0 to 255 | `NULL` cells in result grids |
| `selection_bg` | color | `#1f4a7a` | `"#rrggbb"` or 0 to 255 | Background of selected text |
| `cursor_line_bg` | color | `#2a2d36` | `"#rrggbb"` or 0 to 255 | Background of the cursor line |
| `search_bg` | color | `#5c5a1e` | `"#rrggbb"` or 0 to 255 | Background of find matches |
| `search_current_bg` | color | `#b0602a` | `"#rrggbb"` or 0 to 255 | Background of the current find match |
| `placeholder_bg` | color | `#3d414b` | `"#rrggbb"` or 0 to 255 | Background of snippet placeholders |
| `error` | color | `#f7768e` | `"#rrggbb"` or 0 to 255 | Error messages |
| `warning` | color | `#e0af68` | `"#rrggbb"` or 0 to 255 | Warnings |
| `ok` | color | `#9ece6a` | `"#rrggbb"` or 0 to 255 | Success messages |
| `production` | color | `#d7263d` | `"#rrggbb"` or 0 to 255 | Marker for production connections (see [Production safety](../guides/production-safety.md#production-connections)) |
| `tooltip_bg` | color | `#1c202b` | `"#rrggbb"` or 0 to 255 | Background of a button's tooltip |

## `[ai]`

The AI tab's provider and the limits of the agent (see the [AI agent guide](../guides/ai-agent.md)). The API key is never in the
file: it comes from `ANTHROPIC_API_KEY` or the system keyring (an `acp` provider needs no key). A bad value shows a warning and
keeps its default.

| Key | Type | Default | Values | Meaning |
|---|---|---|---|---|
| `provider` | string | `"anthropic"` | the name of an `[ai.providers.<name>]` entry | The provider in use; a name that matches no entry shows a warning and the AI tab reports the configuration as invalid |

## `[ai.providers.<name>]`

One table per provider; `anthropic` exists without being written. Any name works.

| Key | Type | Default | Values | Meaning |
|---|---|---|---|---|
| `kind` | string | `"anthropic"` | `"anthropic"`, `"acp"` (`"openai-compatible"` is recognized but not supported yet) | Which API the entry talks to. `"acp"`: an agent spoken to over the Agent Client Protocol on stdio, such as `opencode acp`, which brings its own tools and needs no API key |
| `model` | string | `"claude-opus-5-5"` | a model id | The model |
| `effort` | string | `"high"` | `"low"`, `"medium"`, `"high"`, `"xhigh"`, `"max"` | How much reasoning effort the model spends (an `acp` agent hears `low`, `default`, `high` or `max`) |
| `command` | string | `"opencode"` | an executable | `acp`: the agent's executable |
| `args` | array of strings | `["acp"]` | | `acp`: its arguments |
| `mode` | string | `"build"` | `"build"`, `"plan"` | `acp`: the agent's session mode; `plan` is its read-only agent, when it has one |
| `ladder` | table or array | none | see below | `acp`: the named steps (model and effort) the AI tab's mode key walks through |

An `acp` provider needs no API key, asks no first-use notice, and has no Read-only / Free mode: its
agent runs the statements itself, with its own tools (an MCP server of the user's, for
instance, which may serve the same connections by name). The AI tab's mode key (`Ctrl+L`)
steps through the ladder instead, and the header shows the step in use.

## `[ai.providers.<name>.ladder.<step>]`

One table per step, named by its key (the steps come in alphabetical order), or an array of
tables with a `name` each (in the order written):

```toml
[ai]
provider = "opencode"

[ai.providers.opencode]
kind = "acp"
mode = "build"                               # read-only agent: "plan"
model = "zhipuai-coding-plan/glm-5.3-flash"  # the step in use
effort = "low"

[ai.providers.opencode.ladder.fast]
model = "zhipuai-coding-plan/glm-5.3-flash"
effort = "low"

[ai.providers.opencode.ladder.thinking]
model = "zhipuai-coding-plan/glm-5.4"
effort = "high"
```

| Key | Type | Default | Values | Meaning |
|---|---|---|---|---|
| `model` | string | required | a model id | The step's model |
| `effort` | string | the entry's | `"low"`, `"medium"`, `"high"`, `"xhigh"`, `"max"` | The step's effort |

## `[ai.agent]`

| Key | Type | Default | Values | Meaning |
|---|---|---|---|---|
| `max_rows` | integer | `200` | 1 to 5000 | Result rows sent to the model per query |
| `max_steps` | integer | `30` | 1 to 200 | Tool calls per question |
| `query_timeout` | integer | `60` | 1 to 3600 | Seconds allowed for each command the agent runs |

## `[keys]`

Other keys for any action of the shortcut tables, and for the actions that are only in the
command palette. The full notation, the rules about conflicts and the table of every
configurable name are in [Remapping keys](../customization/remapping-keys.md). Each action
takes one key (`"F5"`) or a list (`["F5", "Ctrl+Enter"]`); a list replaces the action's default
keys and `[]` leaves it without a key.

| Key | Type | Default | Values | Meaning |
|---|---|---|---|---|
| `[keys]` | table | the default keys | action name = key or list of keys | Global and outside-the-editor actions |
| `[keys.ai]` | table | the default keys | action name = key or list of keys | The AI tab |
| `[keys.databases]` | table | the default keys | action name = key or list of keys | The Databases panel |
| `[keys.files]` | table | the default keys | action name = key or list of keys | The Files panel |
| `[keys.output]` | table | the default keys | action name = key or list of keys | The Output panel |
| `[keys.plan]` | table | the default keys | action name = key or list of keys | The Plan tab |
| `[keys.result]` | table | the default keys | action name = key or list of keys | The result grid |
| `[keys.vim]` | table | the default keys | `leader` and action name = key | Vim mode: the leader key and the keys after it |

## Complete example

A file that sets every key (the theme lists only a few of its colors, and `[keys]` one entry):

```toml
language = "en"
clipboard = "auto"
keymap = "vim"
mouse = true
buttons = true
icons = "emoji"
connect_timeout_secs = 20
updates = "auto"

[editor]
indent_style = "space"
indent_size = 2
tab_width = 8
insert_final_newline = true
trim_trailing_whitespace = true

[completion]
auto_open = true
auto_open_delay_ms = 120
keyword_case = "upper"

[format]
keyword_case = "lower"
lines_between_statements = 2
max_line_length = 100

[parameters]
formats = ["${}", "#{}", ":name", "$1", "?"]
postgres = ["${}", ":name", "$1"]
mysql = ["${}", ":name", "?"]
mariadb = ["${}", ":name", "?"]
sqlite = ["${}", ":name", "?"]

[execution]
inside_statement = "ask"

[theme]
name = "dark"
colors = "truecolor"
accent = "#56b6c2"
keyword = "#7aa2f7"
string = 114

[ai]
provider = "opencode"

[ai.providers.opencode]
kind = "acp"
command = "opencode"
args = ["acp"]
mode = "build"
model = "zhipuai-coding-plan/glm-5.3-flash"
effort = "low"

[ai.providers.opencode.ladder.fast]
model = "zhipuai-coding-plan/glm-5.3-flash"
effort = "low"

[ai.agent]
max_rows = 100
max_steps = 20
query_timeout = 90

[keys]
run = ["F5", "Ctrl+Enter"]
```

## .editorconfig

For files in the workspace, `.editorconfig` files inside the workspace folder apply (those in
folders above its root are ignored): `indent_style`, `indent_size`, `tab_width`,
`max_line_length` (the formatter's width; `off` means no limit), `insert_final_newline` and
`trim_trailing_whitespace`. Saving applies the settings as a single undo step. The rules are
read again when "Save as" gives a console a name.

## snippets.toml

Your own snippets go in `snippets.toml` in the configuration folder, next to `config.toml`
(`~/.config/databasetui/snippets.toml`). The file is optional; the behavior of snippets is
described in [Autocomplete and snippets](../guides/autocomplete-snippets.md).

```toml
[[snippet]]
prefix = "selw"                  # what you type before Tab
description = "SELECT … WHERE"   # optional, shown in the list
body = """
SELECT ${2:*}
FROM ${1:table}
WHERE $0;"""
dialects = ["postgres", "mysql"] # optional: postgres, mysql, sqlite (mariadb uses mysql)
```

In a body, `$N`, `${N}` and `${N:default}` are fields (the default may hold other fields), `$0`
is where the cursor ends (the end of the snippet when absent), `\$`, `\}` and `\\` are escapes,
and a tab in the body becomes the tab's indentation. In a TOML `"""` string a backslash has to
be doubled (`\\$`; a `'''` string keeps it as it is). Lines after the first keep the indentation
of the line where the snippet expands. A snippet with the same prefix as a built-in replaces
it, only for the dialects it lists (all of them without `dialects`). The file is read when
databasetui starts and by "Reload snippets" in the command palette. A syntax or TOML error
ignores the whole file, keeps the built-ins and writes a warning with the line to the Output.

## connections.toml

Saved connections live in `connections.toml` in the configuration folder; it never contains
passwords, which go to the system keyring. The SSH tunnel of a connection (see [SSH tunnels](../guides/ssh-tunnels.md)) is a sub-table; the connections themselves are described in [Connections](../guides/connections.md):

```toml
[[connection]]
id = "orders"
name = "orders"
group = "Acme"              # optional: the folder it shows in (see Connections)
kind = "postgres"
host = "db.internal"        # the database host, as seen from the bastion
port = 5432
user = "app"

[connection.ssh]
host = "bastion-prod"       # an alias of ~/.ssh/config, or a host name / IP
# user = "me"               # optional: overrides ~/.ssh/config
# port = 22022
# identity_file = "~/.ssh/id_ed25519"
secrets = "keyring"         # keyring | ask | none (SSH passwords and passphrases)
```

A connection that follows a Docker container (see
[Docker containers](../guides/connections.md#docker-containers)) has a `[connection.docker]`
sub-table instead; its `host` and `port` are only a fallback for when Docker cannot be asked:

```toml
[[connection]]
id = "shop-db"
name = "shop-db"
kind = "postgres"
host = "127.0.0.1"          # fallback, and the host used when Docker publishes on 0.0.0.0
port = 55432                # fallback: the real port is asked of Docker on every connect
user = "app"
database = "app"

[connection.docker]
project = "shop"            # the Compose project (label com.docker.compose.project)
service = "db"              # the Compose service (label com.docker.compose.service)
# container = "legacy-mysql"  # outside Compose: the container's name, instead of project and service
# container_port = 5432     # the database's port inside the container; default 5432 or 3306
```

A connection with both `[connection.ssh]` and `[connection.docker]` uses the tunnel and
ignores the container.
