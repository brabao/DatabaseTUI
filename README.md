# DatabaseTUI

A fast terminal database client with a DataGrip-like workflow, written in Rust with
[ratatui](https://ratatui.rs). The binary is called `databasetui` (it was `dbtui` during development; to keep typing the short name, `alias dbtui=databasetui`).

> **Status: early development — milestone M8 (polish) is done.**
> Mouse, themes, remappable keys and prebuilt binaries with an installer, on top of
> EXPLAIN plans and a SQL formatter (M7), autocomplete and snippets (M6), the SSH
> tunnels (M5), the network databases, transactions and production safeguards (M4), the
> SQLite foundation (M1), the productivity features (M2) and the vim keymap (M3).

Available now:

- **Panels and editor (M1):** Files, Databases (connection tree), Output (execution
  history) and a paged Result grid; SQL editor tabs; run the statement under the cursor
  or a selection; saved connections.
- **Result (M2):** one result tab per statement; range selection (`Shift`+movement,
  `Ctrl+A`); copy in eight formats; export to a file (optionally re-running the query to
  get every row); a viewer for the whole value of a cell.
- **Editor (M2):** find and replace (literal or regex), `.editorconfig` support, a command
  palette (`Ctrl+P`), and files that remember their connection.
- **Session (M2):** tabs, connections, cursors and panels come back when you reopen the
  app, and unsaved changes survive a crash.
- **Output (M2):** filter by tab or connection, search with `/`, and view or copy the
  whole SQL of an entry.
- **Vim mode (M3):** an optional vim keymap for the editor (normal, insert, visual,
  visual line and visual block modes, operators, text objects, counts, `.`, search,
  `:` commands and a register tied to the clipboard) and vim navigation in the panels.
  With either keymap, `/` filters the Files and Databases trees and searches the Result
  grid.
- **Network databases (M4):** PostgreSQL 13+, MySQL 8.0+ and MariaDB 10.6+ next to
  SQLite: a connection form with "Test connection", TLS, passwords in the system keyring
  (or asked for when there is none), every PostgreSQL database in the tree, a connection
  and a database per tab, and a real server-side cancel (`F9`).
- **Transactions (M4):** autocommit or manual mode per tab, `F7` commit and `F8`
  rollback, `TX` / `TX!` / `TX?` / `MANUAL` indicators, and a question before a tab with
  an open transaction is closed.
- **Safety (M4):** production connections marked with a red `●` that confirm
  destructive statements before running them, and database errors with their line and
  column ("go to the error" from the Output).
- **SSH tunnel (M5):** reach a database through a bastion (or a chain of them) using your
  `~/.ssh/config`, ssh-agent or key files, with host-key confirmation and passwords asked
  in the app. See [SSH tunnels](#ssh-tunnels).
- **Autocomplete and snippets (M6):** a DataGrip-style suggestion list for keywords,
  functions, schemas, tables, columns, aliases and `JOIN … ON` clauses built from
  foreign keys, plus snippets with placeholders. It works in both keymaps and never
  gets in the way of typing. See [Autocomplete and snippets](#autocomplete-and-snippets).

- **EXPLAIN (M7):** `Ctrl+E` shows the plan of the statement under the cursor as a tree
  in a Plan tab, `Alt+E` runs it with `EXPLAIN ANALYZE` and always rolls it back. See
  [EXPLAIN](#explain).
- **Format SQL (M7):** `Ctrl+Alt+L` (or `Alt+Shift+F`) lays out the file or the selected
  lines, and vim has a `=` operator. It never changes anything but whitespace and keyword
  case. See [Format SQL](#format-sql).
- **Polish (M8):** the mouse in the panels and the editor (see [Mouse](#mouse)), a
  truecolor theme with a 256-color fallback, a light theme and your own colors (see
  [Theme](#theme)), remappable shortcuts (see [Remapping keys](#remapping-keys)),
  resizable panels with `Alt+Shift`+arrows, and prebuilt binaries for Linux and macOS
  with a one-line installer (see [Install](#install)).

Next: the distribution channels listed in the follow-ups (crates.io, Homebrew, AUR,
`.deb` and `.rpm`). See the roadmap below.

Also available in: [Português (Brasil)](docs/README.pt-BR.md).

## Usage

### Install

Prebuilt binaries for Linux (x86_64 and aarch64, static, any distribution) and macOS
(Apple silicon and Intel) are on the [releases page](https://github.com/brabao/DatabaseTUI/releases).
The installer picks the one for your machine, checks its SHA-256 and copies `databasetui`
into `~/.local/bin`:

```sh
curl -fsSL https://github.com/brabao/DatabaseTUI/releases/latest/download/install.sh | sh
# a given release, another directory:
curl -fsSL https://github.com/brabao/DatabaseTUI/releases/latest/download/install.sh | sh -s -- --version v0.1.0 --to ~/bin
```

- `--to DIR` (or `DATABASETUI_INSTALL_DIR=DIR`) installs somewhere else; the directory is
  created if needed. `--version vX.Y.Z` picks a release; `--help` lists everything.
- It needs `curl` and downloads only over HTTPS (a redirect to plain HTTP is refused),
  never uses `sudo` and writes nothing outside that directory. If the directory is not in
  your `PATH`, it prints the line to add.
- To read the script first: download `install.sh`, read it, then run `sh install.sh`.

The checksum catches a corrupted download; it does not prove where the file came from.
Every archive has a signed build provenance attestation that ties it to this repository's
release workflow and the release's tag. To check it, download the archive and verify it
with the [GitHub CLI](https://cli.github.com), naming the release (here `v0.1.0`):

```sh
gh attestation verify databasetui-x86_64-unknown-linux-musl.tar.gz --repo brabao/DatabaseTUI \
  --source-ref refs/tags/v0.1.0 \
  --signer-workflow brabao/DatabaseTUI/.github/workflows/release.yml
```

The archive names are `databasetui-<target>.tar.gz`, with `<target>` one of
`x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, `aarch64-apple-darwin` and
`x86_64-apple-darwin`; each holds the binary, the licenses, this README and the changelog.
See [SECURITY.md](SECURITY.md#verifying-a-release-binary) for checking a binary by hand.

From source, with Rust 1.94 or newer (the binary goes to `~/.cargo/bin`):

```sh
cargo install --locked --git https://github.com/brabao/DatabaseTUI
```

To uninstall, delete the binary (`rm ~/.local/bin/databasetui`, or
`cargo uninstall databasetui`). Your settings, connections and SQL files stay in the
folders that `databasetui --help` lists (see [Files and data](#files-and-data)); delete
them too to remove everything.

### Run

```sh
databasetui
# from a clone: cargo run --release
# or: cargo build --release && ./target/release/databasetui
```

`databasetui --version` and `databasetui --help` (usage and the folders it uses) are the
only options.

To try it with sample data, create a demo SQLite database (50 customers, 1200 orders)
and add it from the Databases panel with `a` (the path may start with `~`; relative paths
are resolved against the current directory):

```sh
scripts/demo-db.sh /tmp/demo.sqlite   # uses sqlite3, or falls back to `cargo run --example demo_db`
```

Then press `F6` to choose that connection for the current tab, type
`select * from orders;` and press `F5`.

To try a network database, start one of the servers of `compose.yaml` (Docker with the
Compose plugin) and add a `postgres` connection to host `127.0.0.1`, port `54318`, user
and database `dbtui`, with the password written in `compose.yaml`:

```sh
docker compose up -d --wait pg18   # also: pg13, mysql80, mysql84, mariadb106, mariadb114
```

### Keyboard shortcuts

The tables below list what the help dialog (`F12`) shows; a test checks that they match
the binding table in `src/app/keys.rs`. In the dialog, a typing key that works only outside
the editor (such as the `?` of `F12 / ?`) is marked with `*`. These are the defaults: any of them can be changed
in `config.toml` (see [Remapping keys](#remapping-keys)).

**Global**

| Key | Action |
|---|---|
| `F5 / Ctrl+Enter` | Run statement |
| `Ctrl+E` | Explain |
| `Alt+E` | Explain analyze |
| `Ctrl+Alt+L / Alt+Shift+F` | Format SQL |
| `F9` | Cancel run |
| `F7` | Commit |
| `F8` | Rollback |
| `F6` | Choose connection |
| `Ctrl+T` | New console |
| `Ctrl+W` | Close tab |
| `Ctrl+PgDn` | Next tab |
| `Ctrl+PgUp` | Previous tab |
| `Ctrl+S` | Save |
| `Ctrl+Q` | Quit |
| `Ctrl+P` | Command palette |
| `Ctrl+F` | Find |
| `Ctrl+H` | Replace |
| `F12 / ?` | Help (`?` only outside the editor) |
| `F1 / Alt+1` | Files: show, focus, hide |
| `F2 / Alt+2` | Databases: show, focus, hide |
| `F3 / Alt+3` | Result: show, focus, hide |
| `F4 / Alt+4` | Output: show, focus, hide |
| `F11 / Alt+M` | Editor fullscreen |
| `Tab / Shift+Tab` | Cycle focus (outside editor) |
| `Alt+← / Alt+→ / Alt+↑ / Alt+↓` | Move focus |
| `Alt+Shift+←` | Move divider left |
| `Alt+Shift+→` | Move divider right |
| `Alt+Shift+↑` | Move divider up |
| `Alt+Shift+↓` | Move divider down |
| `Esc` | Back to editor (outside the editor; standard keymap only) |

`F1`–`F4` (or `Alt+1`–`Alt+4`) show and focus a hidden panel, focus a visible one, and
hide the panel when it already has focus. Result and Output share the bottom dock.

**Resizing.** `Alt+Shift+←→↑↓` move the nearest divider (2 columns or 1 row per press):
`←`/`→` move the left column's border; `↑`/`↓` move the border between Files and Databases
when one of them has focus, and the border above the bottom dock when the editor or the
bottom dock has. The sizes are percentages of the terminal, are kept in the session, and
stop at the minimums (the left column from 16 columns, leaving 40 for the editor; Files and
Databases 3 rows each). "Reset panel sizes" in the command palette restores the defaults
(22% / 40% / 40%). When the tabs bar is full, `‹` and `›` mark the tabs hidden on each side.

`Ctrl+Alt+L` locks the screen on several Linux desktops (KDE, Xfce, Cinnamon), which is why
`Alt+Shift+F` formats too. Formatting works on the selected lines, or on the whole file, and
changes only whitespace and keyword case, as a single undo step (see Configuration).

**Files** (panel focused)

| Key | Action |
|---|---|
| `Enter` | Open file / expand folder |
| `a` | New file |
| `A` | New folder |
| `r` | Rename (a change of case only, `a.sql` to `A.sql`, works on case-insensitive file systems too) |
| `d` | Delete file (folders too) |
| `/` | Filter the tree |

**Databases** (panel focused)

| Key | Action |
|---|---|
| `Enter` | Expand / collapse node |
| `a` | New connection |
| `e` | Edit connection |
| `d` | Delete connection |
| `R` | Reload metadata |
| `/` | Filter the tree |

**Result** (panel focused)

| Key | Action |
|---|---|
| `[` | Previous result |
| `]` | Next result |
| `Enter` | View value |
| `y / Ctrl+C` | Copy selection |
| `Y` | Copy as… |
| `e` | Export… |
| `Ctrl+A` | Select all |
| `/` | Search the grid |
| `n` | Next match |
| `N` | Previous match |

`Shift` plus a movement key extends the selection to a range; `Ctrl+A` selects
everything loaded so far.

**Plan** (panel focused, on a result tab that shows a plan)

| Key | Action |
|---|---|
| `[` | Previous result |
| `]` | Next result |
| `Enter` | Expand / collapse plan node |
| `←` / `h` | Collapse plan node / parent (raw: scroll left) |
| `→` / `l` | Expand plan node (raw: scroll right) |
| `v` | Plan node details |
| `r` | Plan: tree / raw text |
| `y` | Copy plan text |

The tree, the raw text and the node list move with the navigation keys below (`↑` `↓`,
`PgUp` `PgDn`, `Home` `End`, and with vim `j` `k` `gg` `G`).

**Output** (panel focused)

| Key | Action |
|---|---|
| `Enter` | Go to the error (on other entries: open SQL in a new console) |
| `o` | Open SQL in a new console |
| `f` | Filter: all / tab / tab's connection |
| `/` | Search the history |
| `v` | View full SQL |
| `y` | Copy SQL |

**Navigation** (Files, Databases, Result and Output)

| Key | Action |
|---|---|
| `↑` / `k` | Up |
| `↓` / `j` | Down |
| `←` / `h` | Left / collapse / go to parent |
| `→` / `l` | Right / expand / open file |
| `PgUp` / `Ctrl+u` | Page up |
| `PgDn` / `Ctrl+d` | Page down |
| `Home` / `0` | First item (grid: first column) |
| `End` / `$` | Last item (grid: last column) |
| `Ctrl+Home` / `gg` | First row (grid: first cell) |
| `Ctrl+End` / `G` | Last row (grid: last loaded cell) |

With the vim keymap, each key is also listed with its vim equivalent (`^` is `0` too;
`Ctrl+u` / `Ctrl+d` move half a page). Counts work (`5j`, `3G`, `12gg`, up to 99999);
`gg` and `G` keep the column in the result grid, and `{n}G` past the loaded rows goes to
the last loaded row while more rows are fetched. The arrows always work.

**Completion** (editor, both keymaps; with vim, in insert mode)

| Key | Action |
|---|---|
| `Ctrl+Space / Ctrl+@` | Open the list now |
| `Enter / Ctrl+Y` | Accept the suggestion |
| `Tab` | Accept and replace the rest of the word |
| `↑ / ↓ / Ctrl+N / Ctrl+P` | Move in the list |
| `Esc / Ctrl+E` | Close the list only |
| `prefix+Tab` | Expand the typed snippet prefix |
| `Tab / Shift+Tab` | Next / previous snippet field |

`Ctrl+P` is the command palette while the list is closed; with the list open it moves
up. With the vim keymap, `Ctrl+N` / `Ctrl+P` in insert mode open the list, as in vim
itself, so the palette is reached with `Esc` and then `Ctrl+P`. See
[Autocomplete and snippets](#autocomplete-and-snippets).

**Vim** (vim keymap)

| Key | Action |
|---|---|
| `i a I A o O` | Enter insert mode |
| `v / V / Ctrl+v` | Visual, visual line and visual block |
| `u / Ctrl+r` | Undo / redo |
| `.` | Repeat the last change |
| `gv` | Select the last selection again |
| `/ ? n N * #` | Search the text |
| `<Space>r` | Run the query |
| `<Space>e` | Explain the query |
| `<Space>E` | Explain analyze the query |
| `<Space>f` | Format SQL (the file or the selection) |
| `={motion} / == / =` | Format lines (motion, line, selection) |
| `:w` | Save the file |
| `:q` | Close the tab (or quit) |
| `:q!` | Close discarding changes |
| `:wq` | Save and close |
| `:e {file}` | Open a file |
| `:{N}` | Go to line N |
| `:s/a/b/g` | Substitute with a pattern |
| `:noh` | Clear the search highlight |

The help lists this section only while the vim keymap is on; see
[Vim mode](#vim-mode) for everything it supports. With the vim keymap on, `Esc` in a
panel only cancels a pending count, filter or search and keeps the focus; leave a panel
with `F1`–`F4`, `Alt`+arrows or `Tab`.

With the standard keymap, `Ctrl+V` pastes from the system clipboard when there is one
(otherwise from databasetui's own clipboard); pasting through the terminal works as before.
With vim, `Ctrl+v` starts a visual block and `p` / `P` paste.

### Connecting to PostgreSQL, MySQL and MariaDB

In the Databases panel, `a` opens the connection form, `e` edits the selected connection
and `d` deletes it. In the form, `Tab` / `↓` and `Shift+Tab` / `↑` move between fields,
`Space` or `←` / `→` change a choice, `Enter` saves, `Ctrl+T` tests the connection and
`Esc` closes the form.

| Field | Meaning |
|---|---|
| Name | The name shown in the tree and on the tabs |
| Type | `sqlite`, `postgres`, `mysql` or `mariadb`; changing it suggests the default port (5432 or 3306) unless you typed one |
| Path | SQLite only: the database file |
| Host, Port, User | Where and as whom to connect |
| Password | Typed masked (`•`). When editing, leave it empty to keep the saved password |
| Password mode | `keyring` (default), `ask` or `none`; see below |
| Database | The database to open (PostgreSQL) or the default schema (MySQL, MariaDB); empty means the server's default |
| TLS | `disable`; `prefer` (default: TLS when the server offers it, plain otherwise); `require` (TLS, the certificate is not checked); `verify-ca` (the certificate must be signed by a trusted CA); `verify-full` (also the host name) |
| CA | Only with `verify-ca` / `verify-full`: a PEM file trusted in addition to the system's roots |
| SSH tunnel | Network engines: `off` (default) or `on`; see [SSH tunnels](#ssh-tunnels) |
| SSH host, SSH user, SSH port, SSH key | With the tunnel on: an `ssh_config` alias or a host name, and optional overrides of what `~/.ssh/config` says |
| SSH secrets | `keyring` (default), `ask` or `none`: where SSH passwords and key passphrases are kept |
| Production | Marks the connection as production (see [Production connections](#production-connections)) |
| Transactions | `default` (manual on production connections, autocommit otherwise), `auto` or `manual` |

**Test connection** (`Ctrl+T`) connects in the background without saving and shows
`OK — {product} {version}` or the error under the fields; `Esc` stops a test in progress
and keeps the form. Connecting never blocks the interface and gives up after
`connect_timeout_secs` (10 seconds by default, see [Configuration](#configuration));
`F9` on a tab that is still connecting gives up at once.

**Passwords.** databasetui never writes a password to a file, a log, the history or a
message. With `keyring`, the password is saved in the system keyring (the Secret
Service on Linux, such as GNOME Keyring or KWallet; the Keychain on macOS) under the
service `databasetui`: the one typed in the form when you save it, and one typed in the
password dialog once it has worked. With `ask`, it is asked for the first
time a connection needs it and kept in memory until you quit. With `none`, no password
is sent (trust or peer authentication); databasetui ignores `PGPASSWORD`, `.pgpass` and the
other `PG*` variables, so a connection only uses what is saved in it. When a password is
missing or the server rejects it, a dialog asks for it (with the server's message) and
the action that needed the connection (run, expand the tree, export, test) goes on;
`Esc` gives up. Deleting a connection deletes its password, and changing its Type drops
the saved one (it belongs to another account).

When there is no usable keyring (no Secret Service running, an error, or no answer within
5 seconds, for example while it waits to be unlocked), databasetui says so once per run and
keeps passwords in memory only: they are asked for again the next time you start it.

**Databases and tabs.** A PostgreSQL connection lists every database of the server that
accepts connections (templates are left out) under its node, the default one marked with
`*`; each expanded database opens its own connection for the metadata. MySQL and MariaDB
list their schemas directly, like SQLite. `F6` chooses the tab's connection and then its
database (the list loads in the background, with the default database selected). The tab
label reads `[connection/database] title`. Choosing another database opens a new session
on PostgreSQL and runs `USE` on MySQL and MariaDB; a `USE` you run yourself updates the
label too. Files and the session remember each tab's database.

**Server versions.** Older servers than PostgreSQL 13, MySQL 8.0 and MariaDB 10.6 get a
warning in the status bar once per connection and run, and databasetui still connects. A
MariaDB server saved as `mysql` (or the other way round) is used as what it really is,
with a warning.

**Values.** Statements you type run through the text protocol, so every column arrives as
text and is shown by its type: integers, floats and decimals (an integer too large for 64
bits, such as a big `BIGINT UNSIGNED`, becomes a decimal), booleans (PostgreSQL only;
MySQL's `TINYINT(1)` stays a number, as the server says), bytes, JSON, UUIDs, dates and
times as the server writes them. Types databasetui does not know (enums, arrays, geometry,
extensions) show as text and never make a query fail. MySQL and MariaDB sessions keep the
server's `sql_mode` and time zone, as the official client does.

**Cancelling.** `F9` sends the database's own cancel on a short extra connection
(`pg_cancel_backend` on PostgreSQL, `KILL QUERY` on MySQL and MariaDB), once per press;
if the statement has not stopped after 5 seconds, press it again. databasetui waits for a cancel
to finish before it starts anything else on that connection, so a late cancel never hits
the next statement; if the extra connection does not answer in 5 seconds, it closes the
tab's connection instead (the next run reconnects). A failed cancel request is shown in
the status bar and the query goes on.

A new run in a tab whose result still has rows to fetch first cancels that result on the
server. Inside a PostgreSQL transaction, where a cancel would abort the whole transaction,
databasetui reads and discards the remaining rows instead (`Discarding the result…`); `F9`
then asks before cancelling anyway. A new run while a statement of an open transaction is
still running asks too, except on MySQL and MariaDB: cancelling it aborts the transaction on
PostgreSQL, and on SQLite interrupting a write rolls the whole transaction back. A running
`Ctrl+E` or `Alt+E` does not ask: cancelling it goes back to its savepoint only (SQLite's
plan writes nothing), and the transaction stays open. If a cancel cannot reach the server
within 5 seconds, the tab's connection is closed and an open transaction is lost, for a plan
as for a query.

If the connection drops (the server restarted, the network failed), the tab is free
again, the message says when an open transaction was lost, and the next run reconnects.

### SSH tunnels

Turn on **SSH tunnel** in the connection form (PostgreSQL, MySQL and MariaDB; SQLite is a
local file) to reach a database that only a bastion host can see. databasetui opens the SSH
connection itself, in the background (no `ssh` binary is needed, except for a
`ProxyCommand`), and the database driver talks to a private Unix socket that the tunnel
forwards to the database host and port of the form. The tunnel is shared by every tab and
session of the same saved connection and closes after about a minute without use.

In `connections.toml` the tunnel is a sub-table of the connection:

```toml
[[connection]]
id = "orders"
name = "orders"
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

**Precedence**, as in `ssh -l user -p port -i key alias`: a field filled in the form, then
`~/.ssh/config`, then `/etc/ssh/ssh_config`, then OpenSSH's defaults (port 22, your local
user, `~/.ssh/id_{rsa,ecdsa,ecdsa_sk,ed25519,ed25519_sk}`). A key given in the form is
tried before the `IdentityFile` lines. The form shows what `~/.ssh/config` gives for each
empty field, and the jump hosts, while you type. The config is read again for every new
tunnel, so editing it needs no restart.

**LocalForward.** If the alias has a `LocalForward 33306 db.internal:3306`, the form
offers its target as Host and Port of the database (once, until you change them), because
that is the address the bastion sees. The forward itself is never opened.

**What is read from `~/.ssh/config`.** `Host` patterns (`*`, `?`, `!`), `Match` with
`all`, `host`, `originalhost`, `user` and `localuser` (`final` and `canonical` count as
true), `Include` (globs, up to 16 levels) and the tokens `%%`, `%h`, `%p`, `%r`, `%u`,
`%n`, `%d`, `%l`, `%L`, `%i`, `%k` and `%j` where OpenSSH accepts them, plus `~` and
`${VAR}`. The first value wins; `IdentityFile` and `CertificateFile` accumulate.

| Group | Keywords |
|---|---|
| Destination | `HostName`, `Port`, `User`, `HostKeyAlias` |
| Keys | `IdentityFile`, `CertificateFile`, `IdentitiesOnly`, `IdentityAgent`, `AddKeysToAgent` (ignored: databasetui never adds keys to the agent) |
| Methods | `PubkeyAuthentication`, `KbdInteractiveAuthentication`, `PasswordAuthentication`, `PreferredAuthentications`, `BatchMode`, `NumberOfPasswordPrompts` |
| Jumps | `ProxyJump` (a chain, `user@host:port`, or `none`), `ProxyCommand` (run with `sh -c`; `none` turns it off) |
| Host keys | `UserKnownHostsFile`, `GlobalKnownHostsFile`, `StrictHostKeyChecking`, `HashKnownHosts` |
| Timing | `ConnectTimeout`, `ServerAliveInterval`, `ServerAliveCountMax` |
| Form | `LocalForward` (only to suggest the database host and port) |

Other keywords are ignored. Keywords that would change the behaviour and are not
supported (`ControlMaster`, `ControlPath`, `ProxyUseFdpass`, `CanonicalizeHostname`) show
up as warnings under the fields and in the result of Test connection. `RevokedHostKeys` and
`KnownHostsCommand` decide whether a host key is trusted, so with any value but `none` the
connection is refused (they are not supported yet). A `Match` block with an unsupported
criterion (`exec`, `localnetwork`, `tagged`) is skipped, which can drop a `ProxyJump`; a
warning says so. Warnings of a tunnel that was just established (these, and the logins':
agent unreachable, key file missing, `known_hosts` not writable) also show once in the
status bar when you connect.

**Authentication.** Methods are tried in the order OpenSSH would, honouring
`PreferredAuthentications`: your **ssh-agent** (`SSH_AUTH_SOCK`, or `IdentityAgent`), then
**key files** (ed25519, ECDSA and RSA; OpenSSH and PKCS#8 formats; with
certificates), then **password**, then **keyboard-interactive**. A key protected by a
passphrase and not in the agent asks for it in a dialog; a password, a passphrase or a
keyboard-interactive question (a one-time code, for example) is asked the same way, with
the server's own text, and a wrong answer asks again (`The previous answer was refused`).
Several factors in a row (key, then a code) work.

**Host keys.** databasetui reads the same `known_hosts` files as OpenSSH (`UserKnownHostsFile`
and `GlobalKnownHostsFile`; hashed names and `@revoked` are understood; `@cert-authority`
lines are not). An unknown host opens a dialog with the host, the algorithm and the
fingerprint, and the file the key would go to: `y` trusts the key and writes it to the
first `UserKnownHostsFile`, `n` or `Esc` refuses; `Enter` does nothing on purpose. With
`StrictHostKeyChecking yes` an unknown host is an error, and with `accept-new` or `no` it
is written without asking. **A host key that changed is always an error** (with the
OpenSSH-style warning and the file and line to fix), in every mode and with no question.
If the key cannot be written, it is trusted for this run only, and the message says why.

**Secrets.** Like database passwords, SSH passwords and key passphrases follow the
**SSH secrets** setting: `keyring` saves what you typed once it worked (in the system
keyring, under the service `databasetui`, only for the last hop of the chain), `ask` keeps
it in memory until you quit, and `none` never keeps it. Keyboard-interactive answers
(one-time codes) are never stored. Nothing is written to `connections.toml`.

**Test connection** (`Ctrl+T`) opens a separate tunnel, checks that the bastion can open
the database host and port, connects to the database and reports
`SSH ok: <host> (<algorithm>) · <product> <version>`, so a failure says which step failed.
If the tunnel drops while connected, the tab says `SSH tunnel dropped` and the next run
reconnects it.

**Not supported:** Windows; Kerberos/GSSAPI; `@cert-authority` in `known_hosts`; FIDO
(`sk-*`) keys outside the agent and DSA keys; reusing OpenSSH's `ControlMaster`; agent
forwarding, `RemoteForward`, `DynamicForward`; `Match exec`, `localnetwork` and `tagged`,
and host name canonicalization; pasting an `ssh …` command or an `ssh://` URL.

### Transactions

Each tab runs in **autocommit** (the default) or **manual** mode. The connection's
Transactions field sets the starting mode (`default` is manual on production connections
and autocommit otherwise), and "Toggle autocommit/manual" in the command palette
(`Ctrl+P`; it has no shortcut) switches the current tab. Going back to autocommit with a
transaction open asks to commit or roll it back first.

- In manual mode a transaction opens by itself: PostgreSQL and SQLite get a `BEGIN`
  before the first statement of a run when none is open, and MySQL and MariaDB run with
  `SET autocommit = 0`. Your own `BEGIN`, `COMMIT`, `ROLLBACK` and savepoints work in both
  modes, and `SET autocommit = …` on MySQL or MariaDB switches the tab's mode.
- On SQLite in rollback-journal mode (not WAL), the `BEGIN` of manual mode before a
  `SELECT` keeps a read lock on the file until you commit or roll back, and other
  processes cannot write to the database meanwhile. Production connections start in
  manual mode: end the transaction with `F7` or `F8` after reading, or use autocommit.
- `F7` commits and `F8` rolls back the tab's transaction (both are in the palette too).
- On PostgreSQL, statements that cannot run inside a transaction (`VACUUM`,
  `CREATE INDEX CONCURRENTLY`, `CREATE DATABASE`, `ALTER SYSTEM` and the like) run on
  their own in manual mode when no transaction is open. With one open, databasetui refuses them
  before sending them, so a predictable error never aborts your work.
- The tab label and the editor border show the state: `TX` (a transaction is open), `TX!`
  (it failed: on PostgreSQL an error inside a transaction leaves it accepting only a
  rollback, and `F7` then rolls back and says so), `TX?` (unknown, e.g. after a `CALL` on
  MySQL, whose procedure may commit) and `MANUAL` (manual mode, no transaction open).
- SQLite reports its real state. For network databases databasetui follows the statements it
  runs, and on MySQL and MariaDB it asks the server after `CALL`, `SET … autocommit` and
  `USE`.

**Closing with a transaction open.** Closing the tab, `:q`, choosing another connection or
database for it, editing or deleting its connection, switching its mode and quitting ask
first when its transaction is open (`TX`, `TX!` or `TX?`): `C` commits, `R` rolls back,
`Esc` cancels. Quitting asks once per tab, in tab order. The action goes on only after the
commit or rollback succeeds (10 seconds at most); a failed commit keeps the tab open and
shows the error. `:q!` rolls back without asking (it is vim's "discard"). Closing the
terminal does not ask: the connection drops and the server rolls the transaction back.

### Production connections

Mark a connection as Production in its form and databasetui:

- shows a red `●` before its name in the tree and before the `[` of its tabs;
- opens its tabs in manual mode (unless its Transactions field says `auto`);
- checks every run before sending it (`F5`, `Ctrl+Enter`, `<Space>r`, a selection) and,
  when a statement is destructive, lists the dangerous statements and why in a
  "Production connection" dialog: `Enter` runs the whole run, `Esc` cancels all of it.

Destructive means `DELETE` or `UPDATE` without a `WHERE` at their own level (a `WHERE`
inside a subquery does not count), also inside a CTE (`WITH x AS (DELETE …)`) or in
MySQL's multi-table form; `DROP` of anything; and `TRUNCATE`. `EXPLAIN ANALYZE` counts as
the statement it runs. Commit and rollback are never asked about.

### Errors and positions

When a statement fails and the database says where, the status bar shows
`Line L, column C: message`; the cursor stays where it was. In the Output, `Enter` on an
error entry goes to the error: it activates the tab and puts the cursor on the error when
the statement is still at the same place in the editor, finds it elsewhere in the text
when it moved, and otherwise says the statement is no longer in the editor. On other
entries `Enter` opens the SQL in a new console, and `o` does that on any entry.

PostgreSQL gives the exact character; MySQL and MariaDB give a line (`at line N`), so the
cursor goes to the start of that line of the statement; SQLite's position is best effort.

### Result tabs

Every statement that returns rows gets its own result tab, and so does a statement that
fails (it shows the error). A statement without rows keeps its tab (the summary) only if
it is the last one and no other tab remains. A new run replaces all result tabs of the
editor tab; result tabs are not saved in the session.

### Copy and export

- `y` / `Ctrl+C` copies the selection: a single cell copies its whole value (`NULL`
  becomes the text `NULL`); a range copies in the current copy format (TSV with a header
  by default). `Y` opens "Copy as…" to change the format and the header, and the choice
  applies to the next copies of the run.
- `Enter` on a cell opens a viewer with its whole value (`w` wraps lines, `y` copies).
  JSON values are shown re-indented, but a copy still gives the original text.
- `e` exports the result to a file. Formats: CSV, TSV, JSON, JSON Lines, Markdown,
  SQL INSERT, HTML and aligned text. In CSV and TSV a `NULL` is an empty field, in JSON
  and JSON Lines it is `null`, in SQL it is `NULL`, and in Markdown, HTML and aligned
  text it is the text `NULL`; bytes are written in full as hex (`0x…`).
- The default path is `~/{tab name without extension}.{extension}`; changing the format
  changes the extension until you edit the path. An existing file asks for confirmation.
  The file is written to a hidden `.{name}.part` next to it and renamed at the end;
  failure or cancellation removes it.
- When the result is not complete (more pages to load), "all rows" runs the tab's
  query again on a new connection and streams every row to the file. Being another
  connection, it does not see what the tab changed and has not committed yet (manual
  mode or an open transaction). It uses the
  connection that produced the result, even if the tab was switched to another one
  since; if that connection was deleted, the export fails with an error. It connects
  with the same password and timeout as the tab: while it connects the dialog shows
  `Connecting…` and `Esc` cancels. `F9` cancels a running query; with nothing running it
  cancels the export in progress.

**Clipboard.** Copying always fills databasetui's internal clipboard and sends an OSC 52
sequence to the terminal (so it works over SSH). With a local desktop (macOS outside SSH;
Linux with `DISPLAY` or `WAYLAND_DISPLAY` outside SSH) it also fills the system
clipboard. Set `clipboard = "auto"` (default), `"osc52"` or `"system"` in `config.toml`.
OSC 52 is limited to 1,000,000 bytes of base64; a larger copy is not sent to the
terminal and a warning appears. In tmux, enable it with `set -g set-clipboard on`.

### Find and replace

`Ctrl+F` opens the find bar at the bottom of the editor (a single-line selection becomes
the query); `Ctrl+H` also shows the replacement. `Enter`/`↓` next match, `↑` previous,
`Tab` switches to the replacement (`Enter` there replaces the current match), `Alt+A`
replaces all (one undo step), `Alt+C` / `Alt+W` / `Alt+R` toggle case, whole word and
regex (with regex on, `$1` and `${name}` in the replacement expand to groups), `Esc`
closes it. While the bar is open, `Ctrl+C` / `Ctrl+X` / `Ctrl+V` copy, cut and paste the
active field and `Delete` does nothing, so they never edit the SQL behind the bar. At most
10,000 matches are highlighted.

### Command palette

`Ctrl+P` opens a fuzzy-searchable list of every action; `Enter` runs it. Typing `exp`
finds "Export…", for example. While the [completion list](#autocomplete-and-snippets) is
open `Ctrl+P` moves in it instead, and in vim insert mode it opens the list: press
`Esc` first to reach the palette. "Reload metadata" and "Reload snippets" are in the
palette too.

### Autocomplete and snippets

The suggestion list appears by itself while you type, below the cursor, and works the
same way with the standard and the vim keymap (in insert mode). Each row shows a letter
for its kind (`k` keyword, `f` function, `s` schema, `t` table, `v` view, `c` column,
`a` alias, `j` JOIN clause, `+` snippet), the name with the matching letters
highlighted and, on the right, its detail (a column's type and table, a table's
schema, a function's arguments). The footer shows the position (`1/3`) and, when
there is something to say, the state of the metadata (`loading…`,
`metadata: Ctrl+Space to connect`, `metadata: error`). At most 10 rows show at a time
and 200 are kept.

**What it suggests.** The analyzer reads the statement around the cursor token by
token, so it follows subqueries, CTEs and aliases, and it keeps working while the
statement is incomplete:

- after `FROM`, `JOIN`, `UPDATE`, `INSERT INTO` and the like: schemas and tables
  (views included; partitions of a partitioned PostgreSQL table are left out);
- after `JOIN`: first the whole clause built from the foreign keys between the
  tables already in the query (`customers c ON c.id = o.customer_id`), then tables;
- after `alias.` or `table.`: that table's columns, with their types;
- after `schema.`: that schema's tables (it loads when you type the dot);
- in `SELECT`, `WHERE`, `ON`, `GROUP BY` and the like: the columns of the tables in
  the query, aliases, functions and keywords;
- at the start of a statement: snippets and keywords.

The order is: foreign-key `JOIN` clauses, aliases and columns of the tables in the
query, tables on the search path, snippets, functions, keywords and, last, columns of
other tables. Those columns only show from 2 typed characters (1 after
`Ctrl+Space`) and match at the start of a word. Matching is fuzzy, ignores case and
accents and counts camelCase humps as word starts. A column that exists in several
tables of the query is inserted as `alias.column`. A name that needs quoting (mixed
case, a space, a reserved word) is quoted for the dialect (`"…"` on PostgreSQL and
SQLite, backticks on MySQL and MariaDB), and typing `"Ped` completes `"Pedido"`.
`keyword_case` (below) decides the case of keywords.

**Opening and closing.** The list opens by itself 60 ms after the last key when there
is something to offer, or once the schema you typed loads (`auto_open_delay_ms`;
`auto_open = false` turns it off). Pasting, undoing and moving the cursor never open it.
`Ctrl+Space` (`Ctrl+@` is the same key in many terminals) opens it right away, and
shows `no suggestions` for a moment when nothing fits (while the metadata still loads it
stays, with `loading…`). The keys are in the table under
[Keyboard shortcuts](#keyboard-shortcuts). `Enter` or `Ctrl+Y` replace what you typed
of the name; `Tab` also replaces the rest of the word under the cursor. `Esc` or
`Ctrl+E` only close the list (with vim you stay in insert mode; the next `Esc` leaves
it). Typing a character that is not part of a name closes the list and types it. With
the vim keymap, accepting an item is part of the insert: `.` repeats the text that was
inserted and `u` undoes the whole insert.

**Snippets.** A snippet is an abbreviation that expands into SQL with fields to fill
in. Pick one from the list (`Tab` or `Enter`), or type its prefix and press `Tab` with
the list closed (like DataGrip's live templates). That works only where snippets are
offered, at the start of a statement and at keyword positions, never inside a column
or table name, where `Tab` keeps indenting. After the expansion the first field is
selected: type to replace it, `Tab` goes to the next field, `Shift+Tab` to the
previous one, and the last `Tab` (or `Esc`) ends the session with the cursor at `$0`.
A field that appears twice (`$1` used in two places) is a mirror: it copies what you
type in the first one. With the vim keymap, `u` and `.` treat the whole snippet and
what was typed in it as one edit. The built-in snippets:

| Prefix | Expands to |
|---|---|
| `sel` | `SELECT * FROM table` |
| `selw` | `SELECT … FROM table WHERE condition` |
| `selc` | `SELECT count(*) FROM table` |
| `cnt` | `SELECT count(*) FROM table WHERE condition` |
| `ins` | `INSERT INTO table (columns) VALUES (values)` |
| `upd` | `UPDATE table SET column = value WHERE condition` |
| `del` | `DELETE FROM table WHERE condition` |
| `cte` | `WITH name AS (…) SELECT … FROM name` |
| `join` | `JOIN table t ON t.id = other` |
| `ljoin` | `LEFT JOIN table t ON t.id = other` |
| `grp` | `SELECT column, count(*) FROM table GROUP BY column` |
| `ord` | `ORDER BY column DESC` |
| `case` | `CASE WHEN … THEN … ELSE … END` |

Your own snippets go in `snippets.toml` in the configuration folder, next to
`config.toml` (`~/.config/databasetui/snippets.toml`):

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

In a body, `$N`, `${N}` and `${N:default}` are fields (the default may hold other
fields), `$0` is where the cursor ends (the end of the snippet when absent), `\$`,
`\}` and `\\` are escapes, and a tab in the body becomes the tab's indentation. In a
TOML `"""` string a backslash has to be doubled (`\\$`; a `'''` string keeps it as it
is). Lines after the first keep the indentation of the line where the snippet
expands. A snippet with the
same prefix as a built-in replaces it, only for the dialects it lists (all of them
without `dialects`). The file is read when databasetui starts and by "Reload snippets" in
the command palette. A syntax or TOML error ignores the whole file, keeps the
built-ins and writes a warning with the line to the Output (`f` shows it under "all"
entries). Descriptions of the built-ins are translated when databasetui starts; the language
cannot change while it runs.

**Metadata.** The suggestions come from the same cache as the Databases panel,
loaded in the background on a connection of its own, so typing never waits for the
network. Rules worth knowing:

- Loading for completion never asks you anything. It uses an SSH tunnel only if one is
  already open, and when a connection needs a password that is not in the keyring (or
  not typed yet) the list footer says `metadata: Ctrl+Space to connect`. Reading the
  keyring at startup is part of a quiet load, so a locked keyring may show your
  system's unlock prompt.
- `Ctrl+Space` and "Reload metadata" in the command palette are explicit: they may ask
  for the password, the passphrase or the host key, and a connection failure is
  written once to the Output as a warning.
- "Reload metadata" is one palette action. From the editor it reloads the active tab's
  metadata without touching the tree; from the Databases panel (`R` too) it reloads
  the selected node.
- After a DDL statement succeeds the metadata reloads by itself: right away on MySQL
  and MariaDB (DDL commits implicitly there) and, in manual transaction mode, after
  the Commit, including a typed `COMMIT` or `END`.
- On PostgreSQL and SQLite the schemas searched are the server's `search_path`
  (SQLite: `main` and the attached databases). On MySQL and MariaDB it is the tab's
  database (the tab's `[connection/database]` label), or the connection's default
  database before the tab picks or uses one; with neither, the databases are suggested.
- A connection that was only used for completion is closed when no open tab uses it.

**Configuration.** In `config.toml`:

```toml
[completion]
auto_open = true            # open by itself while typing
auto_open_delay_ms = 60     # 0 to 1000
keyword_case = "preserve"   # "preserve" (as typed), "upper" or "lower"
```

### EXPLAIN

`Ctrl+E` (`<Space>e` in vim) shows the plan of the statement under the cursor, or of the
selected statements, without running it. `Alt+E` (`<Space>E`) runs it with `EXPLAIN
ANALYZE`, so the plan also shows the real rows, loops and times. Both are also in the
command palette. A statement that already starts with `EXPLAIN` (or `DESCRIBE`, or
`ANALYZE` on MariaDB) is not explained again: the status bar says to run it with `F5`.

An explain is a run like any other: it replaces the result tabs of the editor tab (one
**Plan** tab per statement), `F9` cancels it, a tab without a connection asks for one, and
each statement is an entry in the Output (its result reads `plan`). A database error
points into your statement, not into the `EXPLAIN …` text databasetui sent.

| Database | Estimated plan | `Alt+E` |
|---|---|---|
| PostgreSQL 13+ | `EXPLAIN (FORMAT JSON)` | `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)` |
| MySQL 8.0.18+ | `EXPLAIN FORMAT=TREE` | `EXPLAIN ANALYZE` |
| MySQL 8.0.16–8.0.17 | `EXPLAIN FORMAT=TREE` | the estimated plan, with a note |
| MySQL before 8.0.16 | `EXPLAIN FORMAT=JSON`: the raw text only | the same, with a note |
| MariaDB 10.6+ | `EXPLAIN FORMAT=JSON` | `ANALYZE FORMAT=JSON` |
| SQLite | `EXPLAIN QUERY PLAN` | the estimated plan, with a note (SQLite does not measure) |

**`EXPLAIN ANALYZE` always rolls back.** It really runs the statement, so databasetui wraps it in
a transaction (or, when the tab has a transaction open, in a savepoint) that it undoes on
every outcome: success, error and `F9`. That holds for a plain `SELECT` too, because a
`SELECT` can call functions that write. Before an `Alt+E` on anything that is not a read-only
`SELECT`, a dialog says the statement will really run and be undone; on a production
connection it is the production dialog. A plain `Ctrl+E` never asks, because it runs
nothing. The exception is **MySQL and MariaDB non-transactional tables (MyISAM, MEMORY)**:
writes to them cannot be rolled back, and the dialog says so. Open transactions are left
as they were; only the savepoint `dbtui_explain` comes and goes.

**The Plan tab** shows the operations as a tree with the object, cost, rows (estimated, and
real with `Alt+E`), loops, time and each node's share. The title tells `estimated`,
`ANALYZE` (a query: nothing was written) or `ANALYZE undone` (a statement that writes) and,
when the database reports them, planning and execution times. The most expensive node (by
its own time with ANALYZE, otherwise by its own cost) is highlighted, and a row count that
is off by 10× or more is marked. On narrow panels the loops, object and cost columns go
first. The keys are in the Plan table above: `Enter`, `←`/`→` fold the tree, `v` shows every
attribute of a node (filter and index conditions included), `r` switches to the raw text the
database returned (indented JSON, the TREE text, or SQLite's tree; scroll it, sideways too,
with the navigation keys and `←`/`→` or `h`/`l`) and `y` copies it. The raw text has no
search: copy it with `y` to look into it elsewhere. If databasetui cannot read a plan (a new
server version), the tab shows the raw text with a note.

### Format SQL

`Ctrl+Alt+L` formats the whole file, or the lines a selection touches (a selection is
extended to whole lines). `Alt+Shift+F` does the same: `Ctrl+Alt+L` is the screen-lock
shortcut of several Linux desktops (KDE, Xfce, Cinnamon), which swallow it before the
terminal sees it. It is also in the command palette. With vim, `<Space>f` formats the file
or the visual selection and `=` is an operator (`=ip`, `==`, `=G`, visual `=`; see Vim mode).
The whole format is one undo step and the cursor stays on the same token. Lines whose first
one starts inside a string, quoted name, comment or `$$` body are not formatted (the status
bar says so): read from there, the inside of that literal would be taken for SQL. A range
that ends inside one keeps it whole. Asked from a panel (the keys are global), the status
bar names the tab that was formatted: `formatted: console-1`.

The layout is compact: each clause (`SELECT`, `FROM`, `JOIN`, `WHERE`, `GROUP BY`, …) starts
a line, its content stays on that line when it fits in `max_line_length`, and otherwise a
list breaks one item per line and a condition before each `AND` / `OR`. Subqueries,
function calls, `CASE` and `VALUES` follow the same rule:

```sql
SELECT o.id, c.name, sum(i.total) AS total
FROM orders o
JOIN customers c ON c.id = o.customer_id
WHERE o.status = 'paid' AND o.created_at > now() - interval '7 days'
GROUP BY o.id, c.name
ORDER BY total DESC;
```

The formatter changes only whitespace and the case of keywords; every result is checked
against the input (the same tokens, in the same order) and a statement that does not pass
stays as it was. Names (tables, aliases, columns, functions, types) keep their case where
they are names: in MySQL, table names and aliases can be case-sensitive (on Linux), so the
formatter never changes a name's case. A table or alias named like a keyword keeps it too
(`FROM t1, nulls first`), and so does a column named like one in a column list, a bare
`SELECT` or `ORDER BY` item and a `SET` target (`SELECT key, next`,
`CREATE TABLE t (key int)`); elsewhere a column name that is also a keyword
(`WHERE key = 1`) may be recased, which does not change its meaning (unquoted column names
ignore case in every supported database). Some keywords are phrases whose words the lexer
partly reads as names (`WITH TIME ZONE`, `AT TIME ZONE`, `LOCK IN SHARE MODE`,
`CURRENT ROW`, `NULLS FIRST`, `TRUE`): their words change case together, and the same words
outside such a phrase (`SELECT time, mode`) are names and keep their case. It formats
`SELECT`, `WITH`, `VALUES`, `TABLE`, `INSERT`, `REPLACE`, `UPDATE`, `DELETE`, `CREATE VIEW`,
`CREATE TABLE` and `CREATE INDEX`; any other statement (`ALTER`, `CREATE FUNCTION`, a
`CREATE TRIGGER … BEGIN … END` body, `DO`, `SET`, `GRANT`, …) is left exactly as it was, and
the status bar counts them (`formatted; 2 unsupported statements were left as they were`).

Settings, in `config.toml` (see [Configuration](#configuration)): `keyword_case` (`upper`,
the default, `lower` or `preserve`), `lines_between_statements` (0 to 2, default 1) and
`max_line_length` (40 to 1000, default 120). In a workspace file, `.editorconfig` wins:
`indent_style`, `indent_size` and `tab_width` set the indentation (tabs count as
`tab_width` columns, wide characters as two) and `max_line_length` the width (`off` means
no limit: clauses still take their own lines but lists never break). Consoles use `[editor]`
and `[format]` of `config.toml`.

### Filtering the trees and searching the grid

These work with both keymaps.

- `/` in Files filters the whole workspace (up to 10,000 entries; past that a warning
  says the filter is limited) and in Databases the nodes already loaded. Names match when
  they contain the text, ignoring case and accents; the folders above a match stay
  visible. The panel title shows `/{text}`. `Enter` stops typing and keeps the filter
  (`Enter` again opens or expands the selection), `Esc` clears it; the selected entry
  stays selected (in Files, with its folders expanded).
- `/` in the Result grid searches the loaded cells the same way; `Enter` goes to the
  first match from the cursor, `n` / `N` to the next / previous one (wrapping, with a
  message) and the matching cells on screen are highlighted. `Esc` clears the search.
- With the standard keymap, the first `Esc` clears an applied filter or search and the
  next one goes back to the editor; with vim, `Esc` never leaves the panel.

### Vim mode

Turn it on with `keymap = "vim"` in `config.toml` (the default is `"standard"`), or for
the current run with "Toggle standard/vim keymap" in the command palette (`Ctrl+P`; it
has no shortcut). The palette switch is not saved: databasetui never writes `config.toml`.
Switching puts every tab in normal mode (or back to the standard editor), ends an insert
in progress as one undo step and drops visual selections. In insert mode `Ctrl+N` and
`Ctrl+P` open and move in the completion list, as in vim itself, so the palette is
`Esc` then `Ctrl+P` (in normal mode `Ctrl+P` opens it directly).

**Modes.** Normal, insert, visual, visual line and visual block. The mode is shown at the
left of the status bar, followed by the keys typed so far in vim notation (`2d`, `g`,
`<Space>`), and at the right of the editor's top border. The cursor is a block in normal
and visual mode, a bar in insert mode and on input lines, and an underline while an
operator or a char (`r`, `f`, `t`, …) is pending; the standard keymap and quitting give
the terminal its own cursor shape back. In normal mode `Esc` (or `Ctrl+C`) only cancels
pending keys.

**Commands.** Anything not listed is ignored in normal mode, as vim does without a bell.

- Motions: `h j k l w b e W B E 0 ^ $ gg G f F t T ; , % { }`, `Ctrl+d` / `Ctrl+u` (half
  the editor's height; a count is ignored), `n N * #`, `/` and `?`; the arrows, `Home`,
  `End`, `PgUp` and `PgDn` too. Counts go up to 99999 (`3w`, `5j`, `12G`, `12gg`);
  further digits are ignored.
- Operators `d c y =` with a motion or a text object (`d2w`, `2dw`, `ci(`, `d/from<CR>`,
  `=ip`); `dd cc yy == D C x X s S Y J r ~ p P o O i a I A`; `u`, `Ctrl+r` and `.`; `gv`;
  `v V Ctrl+v`; `:`; `<Space>r`, `<Space>e`, `<Space>E` and `<Space>f`.
- Text objects: ``iw aw iW aW i" a" i' a' i` a` i( a( ib ab i) a) i[ a[ i] a] i{ a{ iB
  aB ip ap`` (a count on a text object is ignored). Quote objects take the pair on the
  cursor's line, or the first one ahead on it; a doubled quote inside (`'it''s'`) is an
  escape, as in SQL, and a backslash is not special. Brackets span lines.
- In visual modes: motions, text objects, `d x c s y p P r ~ u U J o O $ : =`,
  `<Space>r`, `<Space>e`, `<Space>E`, `<Space>f` and `F5`; `I` and `A` in visual block
  only (there `O` goes to the other corner on the same line).
- Not supported: macros, named registers, marks other than `'<` and `'>`, `>` and `<`,
  `gu` / `gU`, replace mode (`R`), `Ctrl+a` / `Ctrl+x`, `H M L`, `zz`.

Insert mode types chars, `Enter` (keeping the indentation), `Backspace`, `Delete` and
`Tab` (indenting as `.editorconfig` says); the arrows, `Home`, `End`, `PgUp` and `PgDn`
move without leaving it (and `.` repeats them). `Esc` or `Ctrl+C` goes back to normal
mode with the cursor one char to the left. Vim's insert-mode chords (`Ctrl+W`, `Ctrl+U`,
`Ctrl+R`, `Ctrl+O`) do not exist. A paste through the terminal types the text in insert
mode; in normal and visual mode it goes in at the cursor like a charwise `P` (one undo
step, still in normal mode).

**Global shortcuts come first.** Every shortcut of the Global table works in any vim
mode, insert included, and in the middle of a pending command: `Ctrl+W` closes the tab,
`Ctrl+H` opens replace, `Ctrl+F` find and `Ctrl+T` a new console, as in the standard
keymap. Vim only uses chords the table leaves free: `Ctrl+r`, `Ctrl+v`, `Ctrl+d`,
`Ctrl+u` and `Ctrl+c` (which is `Esc`). The find bar (`Ctrl+F`, `Ctrl+H`) works as usual.
The leader (`<Space>`) and the keys after it can be changed in `[keys.vim]` (see
[Remapping keys](#remapping-keys)). For example, with `,` as the leader and `x` to explain:

```toml
[keys.vim]
leader = ","
run = "r"        # ,r runs
explain = "x"    # ,x explains
explain_analyze = "X"
```

**Register and clipboard.** There is one register, the unnamed one. Every yank, delete
and change fills it and also copies the text to the clipboard (OSC 52 and, when there is
one, the system clipboard — like vim with `clipboard=unnamedplus`; the limits under
[Copy and export](#copy-and-export) apply). `p` / `P` read the clipboard, so text copied
anywhere else (a grid cell with `y`, another program) pastes too: when it is the
register's own text it keeps the register's kind (charwise, linewise or block); otherwise
it pastes linewise if it ends in a line break and charwise if not. A paste whose text
arrives from the system clipboard after the buffer changed is dropped with a message.
A paste or a counted insert of more than 10,000,000 chars is refused (`Count too
large`).

**Undo and repeat.** One change is one undo step: the command and the insert it opened,
a `.`, a `:s`, a block insert with its copies. `u` puts the cursor at the start of the
change. `.` repeats the last change; `{n}.` replaces its count (after `d3w`, `2.`
deletes two words). A change made in visual mode repeats on a region of the same shape
from the cursor. Motions, yanks, `u` / `Ctrl+r` and `:` commands are not repeated.

**Search.** `/` (forward) and `?` (backward) take a pattern in the
[`regex` crate syntax](https://docs.rs/regex/latest/regex/#syntax), plus `\<` and `\>`
(word boundaries, both become `\b`) and `\c` / `\C` anywhere in it (ignore / match
case; `\c` wins if both appear). Searches match case by default. `n` / `N` go to the
next / previous match; past the end the search wraps with a message. An empty pattern
(`/<CR>`) repeats the last one, and `/` and `?` work after an operator too
(`d/from<CR>`). While you type, the matches of the text typed so far are highlighted (an
invalid pattern shows nothing, and is reported only on `Enter`); after `Enter` they stay
highlighted until `:noh`, and a new search turns the highlight on again. `*` / `#` search
for the word under the cursor as a whole word, matching case.

**`:` commands.** The command line takes the last line of the editor. It accepts chars,
`Backspace` (on an empty line it closes the line), `Ctrl+U` (clears it), `Enter` and
`Esc`; there is no history. Global shortcuts still work while it is open.

- `:w` saves the file; on a console without a file it opens "Save as", like `Ctrl+S`.
  `:w!` is the same.
- `:w {file}` (or `:w! {file}`) saves as `{file}`, a path relative to the workspace root
  that must stay inside it. Like "Save as", it creates a new file (adding `.sql` when the
  name has no extension) and never overwrites an existing one; naming the tab's own file
  just saves it.
- `:q` closes the tab like `Ctrl+W` (a tab with unsaved changes asks first); on the last
  tab it quits like `Ctrl+Q`. `:q!` closes the tab discarding its changes without asking,
  and on the last tab quits.
- `:wq` and `:x` save the tab if it has changes, then close it only if it is clean: on a
  console without a file they open "Save as" and keep the tab, and a failed save keeps it
  too.
- `:e {file}` opens an existing file of the workspace (or switches to its tab). A missing
  file or one outside the workspace is an error and nothing is created; `:e` without a
  file is an error too.
- `:{N}` goes to line N (clamped to the text), on its first non-blank char.
- `:[range]s/pattern/replacement/[flags]` substitutes, line by line. The range is `%` or
  one or two addresses `a,b`, each `N`, `.`, `$`, `'<` or `'>` with optional `+N` / `-N`;
  without one, the cursor's line. Any punctuation works as the delimiter except `\`, `"`
  and `|` (`:s#a#b#`). Flags: `g` (every match on a line), `i` / `I` (ignore / match
  case). The pattern uses the search syntax above, and an empty one means the last
  search. In the replacement, `&` and `\0` are the match, `\1`–`\9` its groups, `\r` and
  `\n` a line break, `\t` a tab, and `\&`, `\\` and a backslash before the delimiter
  stand for the char itself. It is one undo step, becomes the last search (highlighted),
  and the status bar says `{n} substitutions on {lines} lines`; no match is an error.
- `:noh` (or `:nohlsearch`) turns the search highlight off.

`:` in visual mode opens the line with `'<,'>` already typed, and a count before `:`
gives a range (`3:` opens `:.,.+2`). Commands also take their full or abbreviated vim
names (`:write`, `:quit`, `:xit`, `:edit`, `:sub`, `:nohl`).

**Visual block.** `Ctrl+v` selects a rectangle. `I` inserts before the block on every
line that reaches its left column (shorter lines stay as they are); `A` appends after the
block, padding short lines with spaces, and after `$` it appends at the end of every
line; `c` deletes the block and inserts like `I`. The text typed shows up on the other
lines when you leave insert mode with `Esc`; if it contains a line break, only the first
line gets it. `y` copies the block (its lines joined by line breaks) and `p` / `P` put a
copied block as a block. Columns are chars, as in the rest of the editor: with tabs or
wide characters the highlighted block can look ragged, but it is exactly what gets
edited.

For example, to turn a list of values into SQL literals:

```text
10       '10',
20   →   '20',
300      '300',
```

type `gg<C-v>GI'<Esc>gv$A',<Esc>`: `gg` goes to the first line, `Ctrl+v` starts a block,
`G` stretches it to the last line, `I'<Esc>` puts `'` before every line, `gv` selects the
block again, `$` extends it to the end of every line and `A',<Esc>` appends `',` to each
one. `G$x` then drops the last comma.

**Running.** `<Space>r`, `F5` and `Ctrl+Enter` run the statement under the cursor; in
visual mode they run the selected text (in a block, the text `y` would copy) and the
selection stays. `<Space>e` and `<Space>E` explain the same text, as `Ctrl+E` and `Alt+E`
do (EXPLAIN and EXPLAIN ANALYZE). The leader is `Space`, with no timeout; the leader
followed by any key other than `r`, `e`, `E` or `f` does nothing.

**Formatting.** `=` is an operator, as `d` and `y` are, and always works on whole lines:
`=ip` formats the paragraph (usually the statement), `==` the cursor's line (`3==` three
lines), `=G` down to the end and `=gg` up to the top; in visual modes `=` formats the
lines the selection touches (in a block, the block's lines). `.` repeats it and `u` undoes
it in one step. `<Space>f` formats the whole file, or the selected lines in visual mode,
as `Ctrl+Alt+L` does, and is not repeated by `.`. The cursor stays on the same token.

**Panels.** In Files, Databases, Result and Output the vim keymap adds `h j k l`, `gg`,
`G`, `{n}G`, `{n}gg`, `0`, `^`, `$`, `Ctrl+d` / `Ctrl+u` and counts to the arrows (see
the Navigation table): `h` / `l` collapse and expand in the trees (`l` on a file opens
it) and move between columns in the grid. The pending count shows in the status bar.
`Esc` in a panel cancels a pending count, filter or search and never takes the focus
away from the panel; leave it with `F1`–`F4`, `Alt`+arrows or `Tab`.

### Output

The Output records a large `SELECT` at its first page as `500+ rows` (like DataGrip)
and updates that entry when the query ends: the final count once all pages have been
loaded (scroll to the end, e.g. with `Ctrl+End`), the error if a later page fails, or
the rows loaded so far (still with `+`) when you stop it. The entry keeps the time to
the first page. `f` cycles the filter between all entries, the current tab and the
tab's connection; the tab filter also finds runs of earlier sessions of a restored tab.
`/` filters the loaded entries by SQL, connection or error, ignoring case and accents.

### Session and drafts

databasetui saves `session.toml` every 5 seconds when something changed and on quit: open
tabs (files by their path in the workspace, consoles with their text), each tab's
connection, cursors, the active tab and which panels are visible. Reopening restores
them; a file that disappeared is dropped with a warning. Because consoles are saved
with the session, quitting only asks for confirmation when a file tab has unsaved
changes. A corrupt `session.toml` is renamed to `session.toml.bak` and databasetui starts with
an empty console and a warning.

Every 5 seconds each unsaved tab whose text changed is also written to
`drafts/<tab key>.sql`. Saving or closing the tab deletes its draft, and so does a normal
quit. After a crash, a draft replaces the text of the restored tab with the same key
(one undo step, the tab stays unsaved); a draft with no tab opens as a console. A status
message tells you when this happens.

Only one databasetui saves the session and drafts of a data folder at a time (it locks
`instance.lock` there). Another databasetui started over the same folder warns that its session
and drafts will not be saved: it opens with an empty console, never touches the first
one's files, and asks before quitting with unsaved consoles.

A file remembers the connection you chose for it (`file-connections.toml`, keyed by its
path in the workspace); renaming or deleting it in Files updates that index.

### Mouse

With `mouse = true` (the default) the mouse works in the panels, the tabs, the dividers
and the dialogs. A click is a press and a release on the same spot; a double click is
two presses within 400 ms on the same cell; the wheel moves 3 lines.

| Where | Click | Double click | Drag | Wheel |
|---|---|---|---|---|
| Any panel | focuses it and acts as below | | | scrolls the panel under the pointer, without changing the focus |
| Editor tabs | activates (middle button closes, with the usual confirmations) | | | switches tab |
| `‹` / `›` on the tabs bar | activates the neighbouring hidden tab | | | |
| `Result` / `Output` titles and the result tabs | switches the tab | | | |
| Files / Databases | selects; on the `▸` / `▾` it opens or closes | `Enter` (opens the file, expands) | | scrolls |
| Result grid | selects the cell; `Shift`+click extends | opens the cell's value | selects the range | scrolls; `Shift`+wheel or a horizontal wheel walks the columns |
| Output | selects the entry | `Enter` (goes to the error or reopens) | | scrolls |
| Plan | selects the node; on the marker it folds or unfolds | folds or unfolds | | scrolls (tree and raw text) |
| Dividers between panels | | back to the default size | resizes | |
| Dialogs with a list (palette, pickers, help) | chooses the item without confirming | confirms, as `Enter` | | scrolls the list |
| Outside an open dialog | ignored | ignored | ignored | ignored |

While a dialog is open only the dialog answers the mouse.

#### Mouse in the editor

The mouse never changes the text: it moves the cursor and selects. Clicking closes the
completion list; while a snippet is being filled in, a click outside its current
placeholder ends it (a click inside it does not), and so does a turn of the wheel that
moves the cursor out of it. Over the completion list itself, a click selects an item, a
double click accepts it (as `Enter`) and the wheel moves the selection; the text under the
list is never touched.

With the standard keymap:

| Action | Effect |
|---|---|
| Click | puts the cursor on the character under the pointer (or at the end of the line) and drops the selection |
| `Shift`+click | extends the selection to there |
| Drag | selects from where the button was pressed to the pointer; above or below the text the view scrolls one line per movement |
| Double click | selects the word (the same words as `Ctrl+←` / `Ctrl+→`) |
| Triple click | selects the whole line |
| Wheel | scrolls the view; the cursor only moves when it would leave the screen |

With the vim keymap the mouse works as in Neovim with `mouse=a`:

| Action | Effect |
|---|---|
| Click in normal mode | moves the cursor, never past the last character of the line |
| Click in insert mode | moves the cursor and stays in insert mode |
| Click in visual mode | leaves visual mode and moves the cursor |
| `Shift`+click | extends the selection to there: in visual mode the cursor end moves; otherwise a charwise visual selection starts at the cursor (from insert mode the insert ends as with `Esc`) |
| Drag | charwise visual selection from where the button was pressed (from any mode; from insert mode the insert ends as with `Esc`) |
| Double click | selects the word in visual mode (`viw`) |
| Triple click | selects the line (`V`) |
| Wheel | scrolls as with the standard keymap, without changing the mode |

A click is a motion: it is never repeated by `.` nor undone by `u`, and it cancels a pending
count or operator (`3d`) as `Esc` does. In insert mode it ends the text typed so far, as the
arrow keys do in vim: `.` repeats what was typed after the last click, and `u` undoes the
two parts one at a time. A turn of the wheel that moves the cursor in insert mode does the
same. `gv` selects again the last selection made with the mouse.

The app asks the terminal for clicks and for movements with a button held, so the terminal
no longer selects text by itself. To select text with the terminal anyway, hold `Shift`
while dragging (`Option` in most macOS terminals). Inside tmux, mouse events only arrive
with `set -g mouse on`. To leave the mouse to the terminal altogether, set `mouse = false`
in `config.toml`.

### Configuration

`~/.config/databasetui/config.toml` (all keys optional; an invalid file means defaults
and a warning in the status bar):

```toml
language = "en"        # or "pt-BR"; otherwise LANG/LC_ALL decides
clipboard = "auto"     # "auto", "osc52" or "system"
keymap = "standard"    # or "vim"
mouse = true           # false leaves the mouse to the terminal (see Mouse)
connect_timeout_secs = 10  # 1 to 120: how long connecting may take

[completion]           # see Autocomplete and snippets
auto_open = true
auto_open_delay_ms = 60 # 0 to 1000
keyword_case = "preserve" # or "upper" / "lower"

[editor]               # defaults for consoles and for files without .editorconfig
indent_style = "space" # or "tab"
indent_size = 4
# tab_width = 4        # defaults to indent_size
insert_final_newline = false
trim_trailing_whitespace = false

[format]               # Ctrl+Alt+L / Alt+Shift+F
keyword_case = "upper" # or "lower" / "preserve"
lines_between_statements = 1 # 0 to 2
max_line_length = 120  # 40 to 1000; used when .editorconfig has none

[theme]                # see Theme below
name = "dark"          # or "light"
colors = "auto"        # "auto", "truecolor" or "256"
# keyword = "#7aa2f7"  # any color name below, as "#rrggbb" or 0 to 255

[keys]                 # see Remapping keys below (also [keys.files], [keys.vim], ...)
# run = ["F5", "Ctrl+Enter"]
```

For files in the workspace, `.editorconfig` files inside the workspace folder apply
(those in folders above its root are ignored): `indent_style`, `indent_size`,
`tab_width`, `max_line_length` (the formatter's width; `off` means no limit),
`insert_final_newline` and `trim_trailing_whitespace`. Saving applies the
settings as a single undo step. The rules are read again when "Save as" gives a console a name.

### Theme

`[theme]` in `config.toml` picks a built-in palette (`name = "dark"`, the default, or
`"light"` for light terminal backgrounds) and can override single colors.

- **Color mode.** With `colors = "auto"`, databasetui uses truecolor when `COLORTERM` is
  `truecolor` or `24bit`, or `TERM` ends in `-direct`; otherwise the 256-color palette. It
  only reads the environment once at startup and never queries the terminal. Over SSH
  `COLORTERM` usually does not arrive, and in tmux it depends on your configuration
  (`set -g default-terminal "tmux-256color"` plus `set -as terminal-features ",*:RGB"`);
  in those cases set `colors = "truecolor"` if your terminal supports it, or `"256"` to
  force the fallback.
- **Overrides.** Any of these names can be set to `"#rrggbb"` or to a number from 0 to
  255 (a palette index, used as is in both modes): `accent`, `on_accent`, `border`,
  `border_focused`, `text`, `dim`, `keyword`, `string`, `number`, `comment`, `identifier`,
  `null`, `selection_bg`, `cursor_line_bg`, `search_bg`, `search_current_bg`,
  `placeholder_bg`, `error`, `warning`, `ok`, `production`. In 256-color mode a hex color
  becomes the nearest index of the 6x6x6 cube or the gray ramp (16 to 255).
- **Mistakes.** An unknown theme name, a bad `colors`, a misspelled color or an unknown
  key shows a warning in the status bar and that field keeps its default; the rest of the
  file still applies.

### Remapping keys

Every action of the shortcut tables can get other keys in `config.toml`, and so can the
actions that are only in the command palette:

```toml
[keys]                       # global and outside-the-editor actions
run = ["F5", "Ctrl+Enter"]   # one key or a list; replaces the default keys
format = "Alt+Shift+F"
explain_analyze = []         # no key (still in the palette)
toggle_keymap = "Ctrl+Alt+K" # palette-only actions take keys too

[keys.files]
new_file = "n"

[keys.result]
copy = ["y", "Ctrl+C"]

[keys.vim]
leader = "Space"             # or ",", "\\", ...
run = "r"                    # the key after the leader
explain = "e"
explain_analyze = "E"
format = "f"
```

- **Replacing.** Setting an action replaces all of its default keys in that table; the
  actions you leave out keep theirs. `[]` leaves an action without a key (the palette still
  runs it). The help (`F12`), the palette, the status bar and the messages that name a key
  ("Press F5 to run", the Plan tab's footer) show your keys.
- **Notation.** The one the help shows: `Ctrl+`, `Alt+` and `Shift+` in any case, then one
  character, `F1`–`F12`, `Enter`, `Esc`, `Tab`, `Backspace`, `Delete`, `Insert`, `Home`,
  `End`, `PgUp`/`PageUp`, `PgDn`/`PageDown`, `Up`/`Down`/`Left`/`Right` (or `↑↓←→`) or
  `Space`. `Shift+Tab` is the back-tab key and `Shift+a` is `A`; with `Ctrl` or `Alt` the
  case of a letter does not matter (the help shows it uppercase: `Ctrl+E`). On keys that
  are not characters `Shift` counts: `Alt+Shift+←` is not `Alt+←`, and `Shift+F5` does
  not run.
- **Typing keys work outside the editor only.** In `[keys]`, a character without
  `Ctrl`/`Alt`, `Tab`, `Shift+Tab`, `Enter`, `Backspace`, `Delete`, `Esc`, the arrows,
  `Home`/`End` and `PgUp`/`PgDn` (alone or with `Shift`) work only while a panel has focus,
  like `?` for the help: with `run = "r"` the editor still types `r`. The panel tables
  (`[keys.files]`, `[keys.result]`, ...) work in their panel.
- **Conflicts never go unnoticed.** The same key on two actions that can be active together
  (a global key and any other; an outside-the-editor key and any panel's; two keys of one
  panel) shows a warning at startup naming the key and both actions, and the app keeps the
  default. When your key is another action's default key, yours is ignored: remap the
  other action too (`format = "Ctrl+F"` needs `find = "Ctrl+G"` or similar). Between two
  of your keys, the one further down the list below is ignored (conflicts with default
  keys are settled first, and an entry ignored only because of another one that was
  ignored too gets its keys back; the warnings describe the end result). An unknown table
  or action, or a key that cannot be read, also warns and keeps that action's default
  keys; the rest of the file still applies.
- **Hidden keys warn too.** Your key wins, with an informative warning, when it hides a
  key that would do something else there (your action's own default keys never warn):
  - a key that works in a panel (any key of a panel table, and any key of `[keys]`) on
    one of the panels' navigation keys: the arrows, `PgUp`/`PgDn` and `Home`/`End`, alone
    or with `Shift`, and `Ctrl+Home`/`Ctrl+End`; with `keymap = "vim"` also `h`/`j`/`k`/`l`,
    `0`–`9`, `g`, `G`, `^`, `$` and `Ctrl+D`/`Ctrl+U` (`focus_up = "Up"`, or
    `[keys.result] copy = "j"` with vim);
  - with the standard keymap, a global key on one of the editor's editing keys:
    `Ctrl+Z`/`Y`/`X`/`C`/`V`/`A` and `Ctrl+Space`/`Ctrl+@` (the autocomplete).
- **Vim.** With `keymap = "vim"`, a global key of yours on a `Ctrl` key vim uses
  (`Ctrl+D/U/R/V/O/I/A/X/N/P/E/Y/W/H/T/B/F`) shows an informative warning: your key wins
  over vim, as the default global keys do (see [Vim mode](#vim-mode)). `[keys.vim]` sets
  the leader, one character without `Ctrl`/`Alt` (when it is not the space, the space moves
  one character right, as in vim), and the keys after it, distinct characters.
- **Not remappable**, as each keymap's conventions: the editing keys in the editor (arrows,
  `Ctrl+C`/`V`/`Z` of the standard keymap, vim's motions and operators), the panels'
  navigation keys, the autocomplete list's keys and the dialogs' keys. Key sequences
  (`Ctrl+K Ctrl+C`) are not supported, and a change needs a restart.

The names, by table (the list order decides between two of your keys):

| Table | Name | Action |
|---|---|---|
| `[keys]` | `run` | Run statement |
| `[keys]` | `explain` | Explain |
| `[keys]` | `explain_analyze` | Explain analyze |
| `[keys]` | `format` | Format SQL |
| `[keys]` | `cancel` | Cancel run |
| `[keys]` | `commit` | Commit |
| `[keys]` | `rollback` | Rollback |
| `[keys]` | `choose_connection` | Choose connection |
| `[keys]` | `new_console` | New console |
| `[keys]` | `close_tab` | Close tab |
| `[keys]` | `next_tab` | Next tab |
| `[keys]` | `prev_tab` | Previous tab |
| `[keys]` | `save` | Save |
| `[keys]` | `quit` | Quit |
| `[keys]` | `help` | Help |
| `[keys]` | `toggle_files` | Files: show, focus, hide |
| `[keys]` | `toggle_databases` | Databases: show, focus, hide |
| `[keys]` | `toggle_result` | Result: show, focus, hide |
| `[keys]` | `toggle_output` | Output: show, focus, hide |
| `[keys]` | `fullscreen` | Editor fullscreen |
| `[keys]` | `focus_next` | Focus next panel |
| `[keys]` | `focus_prev` | Focus previous panel |
| `[keys]` | `focus_left` | Focus panel to the left |
| `[keys]` | `focus_right` | Focus panel to the right |
| `[keys]` | `focus_up` | Focus panel above |
| `[keys]` | `focus_down` | Focus panel below |
| `[keys]` | `resize_left` | Move divider left |
| `[keys]` | `resize_right` | Move divider right |
| `[keys]` | `resize_up` | Move divider up |
| `[keys]` | `resize_down` | Move divider down |
| `[keys]` | `reset_layout` | Reset panel sizes |
| `[keys]` | `back_to_editor` | Back to editor |
| `[keys]` | `command_palette` | Command palette |
| `[keys]` | `find` | Find |
| `[keys]` | `replace` | Replace |
| `[keys]` | `toggle_keymap` | Toggle standard/vim keymap |
| `[keys]` | `toggle_tx_mode` | Toggle autocommit/manual |
| `[keys]` | `reload_snippets` | Reload snippets |
| `[keys.files]` | `open` | Open file / expand folder |
| `[keys.files]` | `new_file` | New file |
| `[keys.files]` | `new_folder` | New folder |
| `[keys.files]` | `rename` | Rename |
| `[keys.files]` | `delete` | Delete file |
| `[keys.files]` | `filter` | Filter the tree |
| `[keys.databases]` | `filter` | Filter the tree |
| `[keys.databases]` | `toggle` | Expand / collapse node |
| `[keys.databases]` | `new_connection` | New connection |
| `[keys.databases]` | `edit_connection` | Edit connection |
| `[keys.databases]` | `delete_connection` | Delete connection |
| `[keys.databases]` | `reload` | Reload metadata |
| `[keys.result]` | `view_cell` | View value |
| `[keys.result]` | `prev_tab` | Previous result |
| `[keys.result]` | `next_tab` | Next result |
| `[keys.result]` | `copy` | Copy selection |
| `[keys.result]` | `copy_as` | Copy as… |
| `[keys.result]` | `export` | Export… |
| `[keys.result]` | `select_all` | Select all |
| `[keys.result]` | `search` | Search the grid |
| `[keys.result]` | `next_match` | Next match |
| `[keys.result]` | `prev_match` | Previous match |
| `[keys.plan]` | `prev_tab` | Previous result |
| `[keys.plan]` | `next_tab` | Next result |
| `[keys.plan]` | `toggle` | Expand / collapse plan node |
| `[keys.plan]` | `collapse` | Collapse plan node / parent (raw: scroll left) |
| `[keys.plan]` | `expand` | Expand plan node (raw: scroll right) |
| `[keys.plan]` | `details` | Plan node details |
| `[keys.plan]` | `raw` | Plan: tree / raw text |
| `[keys.plan]` | `copy_raw` | Copy plan text |
| `[keys.output]` | `filter` | Filter: all / tab / tab's connection |
| `[keys.output]` | `search` | Search the history |
| `[keys.output]` | `go_to_error` | Go to the error |
| `[keys.output]` | `reopen` | Open SQL in a new console |
| `[keys.output]` | `view_sql` | View full SQL |
| `[keys.output]` | `copy_sql` | Copy SQL |
| `[keys.vim]` | `leader` | The leader (`Space` by default) |
| `[keys.vim]` | `run` | Run the query |
| `[keys.vim]` | `explain` | Explain the query |
| `[keys.vim]` | `explain_analyze` | Explain analyze the query |
| `[keys.vim]` | `format` | Format SQL (the file or the selection) |

### Known limitations

- The editor moves the cursor per character, not per grapheme: a letter with a combining
  accent takes two presses of an arrow key (the cursor sits on the letter's cell for the
  accent), and emoji sequences joined with ZWJ are drawn as separate emoji. Invisible
  direction and formatting characters (such as `U+202E` or `U+200B`, and the blank Hangul fillers) are drawn as a dim
  `·`; the text itself is never changed and copying keeps the real characters.
- Statements are split on `;` and blank lines without a full SQL parser, so a
  `CREATE TRIGGER ... BEGIN ...; END` body (or any statement containing `;` or a blank
  line) is split into broken pieces. The `DELIMITER` command of the `mysql` client is not
  SQL and does not exist here: a script that uses it fails with the server's message.
- MySQL and MariaDB: a `CALL` shows only the first result set of the procedure (a message
  says how many more it returned), and on MySQL the tab shows `TX?` after a `CALL`
  because the procedure may have committed or opened a transaction (MariaDB reports it).
- A tab in manual mode shows `TX?`, and asks before closing, while a statement is still
  running or holds a page of rows, even when no transaction is open yet.
- The production check reads the statement's tokens; it does not look inside code that
  runs later or from text: `PREPARE` / `EXECUTE`, the bodies of triggers, functions and
  procedures (or the `CALL` that runs them) and PostgreSQL `DO` blocks. `ALTER … DROP
  COLUMN` and a `WHERE` that is always true are not detected either.
- PostgreSQL sessions run with `TimeZone = UTC` (the driver library sets it), so
  `timestamptz` values show with `+00` and `now()::date` is the UTC date.
- MariaDB `JSON` columns show as text (the server sends them as `LONGTEXT`).
- MySQL and MariaDB: an empty result of a `SELECT` or `RETURNING`, and the query databasetui
  runs after `CALL`, `SET … autocommit` and `USE` to follow the transaction state, reset
  `SHOW WARNINGS`, which then no longer describes your statement.
- Passwords are wiped from memory on a best-effort basis: the database driver keeps its
  own copies while a connection exists.
- SQLite's error position is best effort; some errors come without one.
- `COPY … FROM STDIN` / `TO STDOUT` is not supported (use a file on the server or
  `\copy` in `psql`), and neither is MySQL's `LOAD DATA LOCAL`.
- SSH tunnels are not available on Windows, and a warning from `~/.ssh/config` only
  shows in the form and in Test connection (see [SSH tunnels](#ssh-tunnels)).
- When a selection runs several statements, a `SELECT` that is not the last one stops
  after its first page of 500 rows (recorded as `500+ rows`) so the statements after
  it are not held up; run it on its own to page through all of its rows. Writes with
  `RETURNING` always run to completion.
- Many terminals send `Ctrl+Backspace` as `Ctrl+H` (byte `0x08`), so it opens find and
  replace instead of deleting a word.
- At startup databasetui asks the terminal one question: whether it supports the kitty
  keyboard protocol. It asks after drawing the first screen, so the screen never waits for
  it, but keys typed before the answer arrives are handled only once it does: over SSH
  that is one network round trip, and with a terminal that never answers, up to 2 seconds
  (the protocol then counts as unsupported). Nothing else at startup waits for the
  terminal.
- "All rows" export re-runs only read-only statements (a `SELECT`, or a `WITH` without
  `INSERT`/`UPDATE`/`DELETE`/`REPLACE`/`MERGE`) on a new connection; for anything else
  only the loaded rows can be exported.
- With the system clipboard in use, a very large copy is formatted on the UI thread and
  can pause the interface for a moment.
- A copy above the OSC 52 limit (1,000,000 base64 bytes) is not sent to the terminal;
  see the clipboard notes above.
- `trim_trailing_whitespace` from `.editorconfig` also trims inside multi-line SQL string
  literals.
- MySQL has no tree for a single-table `UPDATE` or `DELETE` (8.0 and 8.4) nor for an
  `INSERT … VALUES` (8.0): `EXPLAIN FORMAT=TREE` and `EXPLAIN ANALYZE` answer
  `<not executable by iterator executor>` without running it. databasetui then asks for
  `EXPLAIN FORMAT=JSON` and shows that estimate as raw text, with a note (`Alt+E` adds that
  the database does not measure it). MariaDB runs them under `ANALYZE` (undone).
- The MySQL TREE plan is read from text, so an operation databasetui does not know is still a
  node but without its object; the raw text always has everything. MySQL real row counts
  are averages per loop and can show fractions.
- Plans: SQLite has no `ANALYZE`, and MySQL before 8.0.16 has no tree (the raw JSON only);
  the Plan tab says so. A Plan tab is not saved in the session, like any result tab.
- The formatter has no SQL parser: it works on statements it recognizes by their first
  keywords and on a shallow structure, and a statement it does not know stays untouched.
  A `CREATE TRIGGER`/`PROCEDURE` with a `BEGIN … END` body stays as it is (a blank line
  between the header and `BEGIN` still splits it). At narrow widths (`max_line_length` of
  40) a short call can break because of the text that follows it, and a window frame line
  (`ROWS BETWEEN … AND …`) never breaks.
- `Ctrl+Alt+L` is taken by the screen lock on KDE, Xfce and Cinnamon; use `Alt+Shift+F`
  there.
- A `.part` file left behind by a crash blocks exporting to that destination until you
  remove it.
- The pretty-printed JSON in the value viewer is for reading; copying gives the original
  text.
- Vim mode: global shortcuts win over vim in every mode, so in insert mode `Ctrl+W`
  closes the tab instead of deleting a word (and `Ctrl+H` opens replace).
- Vim mode: visual block columns are chars, not screen columns, so with tabs or wide
  characters a block can look ragged.
- Vim mode: search and `:s` patterns use the `regex` crate syntax (plus `\<`, `\>`, `\c`
  and `\C`), not vim's own regex dialect (`\v`, `\(…\)`, `\{n}` and the like).
- Vim mode: no macros, named registers, marks other than `'<` / `'>`, `>` / `<`,
  `gu` / `gU`, replace mode, `Ctrl+a` / `Ctrl+x`, `H M L` or `zz`.
- Autocomplete: `SET search_path` and `ATTACH` typed in a tab do not change the
  suggestions (PostgreSQL and SQLite use the connection's own search path as loaded); on
  MySQL and MariaDB a `USE` does.
- Autocomplete: a connection that needs a password or an SSH tunnel loads its metadata
  by itself only after you connected to it once in this run (or the password is in the
  keyring and the tunnel is open); before that, `Ctrl+Space` asks for it.
- Autocomplete: the analyzer reads tokens, not a full SQL grammar, so unusual syntax
  (vendor extensions, long procedural bodies) can get no suggestions or the wrong ones;
  it never blocks typing. On a table with partitions only the parent is suggested.
- Autocomplete: the language of the built-in snippet descriptions is fixed when databasetui
  starts.
- Switching the keymap from the command palette lasts until you quit; set `keymap` in
  `config.toml` to keep it.
- The Databases filter only sees the nodes already loaded (expand a connection or schema
  first).
- The grid search only sees the loaded rows (scroll to the end, e.g. with `G` or
  `Ctrl+End`, to load the rest); on a very large result it pauses after 250,000 cells and
  `n` / `N` go on from there.

### Language

The interface is available in English and Brazilian Portuguese. The language is picked
from `language = "en"` or `"pt-BR"` in `config.toml`; without it, `LANG`/`LC_ALL`
starting with `pt` selects Portuguese, anything else English.

### Files and data

| Path | Contents |
|---|---|
| `~/.config/databasetui/config.toml` | settings (`language`, `clipboard`, `keymap`, `connect_timeout_secs`, `[editor]`, `[completion]`, `[format]`, `[theme]`, `[keys]`, `mouse`) |
| `~/.config/databasetui/snippets.toml` | your snippets (optional; see [Autocomplete and snippets](#autocomplete-and-snippets)) |
| `~/.config/databasetui/connections.toml` | saved connections (never contains passwords; those go to the system keyring) |
| `~/.local/share/databasetui/workspace/` | your SQL files (and their `.editorconfig`) |
| `~/.local/share/databasetui/history.sqlite` | execution history with the database and error position of each entry (mode 0600, last 5,000 entries) |
| `~/.local/share/databasetui/session.toml` | open tabs, connections and databases, cursors and panels (mode 0600) |
| `~/.local/share/databasetui/file-connections.toml` | the connection and database each workspace file remembers |
| `~/.local/share/databasetui/drafts/` | unsaved-tab drafts, deleted on a normal quit (directory 0700, files 0600) |
| `~/.local/share/databasetui/instance.lock` | locked by the databasetui that owns the session and drafts (mode 0600) |

The paths above are the Linux ones (`$XDG_CONFIG_HOME` and `$XDG_DATA_HOME` move them). On
macOS both folders are `~/Library/Application Support/databasetui` (config files and data
side by side); on Windows they are `%APPDATA%\databasetui\config` and `\data`. `databasetui --help` prints
the folders in use.

Set `DATABASETUI_HOME=<dir>` to use `<dir>/config` and `<dir>/data` instead.

## Roadmap

Details in [docs/superpowers/plans/2026-11-28-roadmap.md](docs/superpowers/plans/2026-11-28-roadmap.md).

| Milestone | Goal |
|---|---|
| M1 (done) | Foundation and end-to-end SQLite: panels, editor tabs, run the statement under the cursor, paged result grid, history |
| M2 (done) | Editor and result productivity: copy/export, search/replace, command palette, session restore |
| M3 (done) | Vim mode |
| M4 (done) | PostgreSQL, MySQL and MariaDB |
| M5 (done) | SSH tunnel |
| M6 (done) | Autocomplete and snippets |
| M7 (done) | EXPLAIN and SQL formatting |
| M8 (done) | Polish: mouse, themes, remappable keys, packaging |

## Build and test

```sh
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
scripts/it.sh   # integration tests against PostgreSQL, MySQL and MariaDB in Docker
```

See [CONTRIBUTING.md](CONTRIBUTING.md) and [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT)
at your option.
