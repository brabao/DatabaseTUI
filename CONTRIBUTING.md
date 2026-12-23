# Contributing to DatabaseTUI

Thanks for your interest! This guide covers the basics.

## Setup

1. Install Rust via [rustup](https://rustup.rs). The `rust-toolchain.toml` in the
   repository selects the stable channel with `rustfmt` and `clippy`.
2. Clone and build:

   ```sh
   git clone https://github.com/brabao/DatabaseTUI
   cd DatabaseTUI
   cargo build
   ```

## Before you open a pull request

```sh
cargo fmt
cargo clippy --all-targets -- -D warnings
cargo test
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps
cargo +1.94 check --all-targets --locked
```

All of them must be clean. Update `CHANGELOG.md` under `[Unreleased]`.

## Integration tests

The PostgreSQL, MySQL, MariaDB and MongoDB drivers are tested against real servers in
Docker (`tests/net_*.rs`). Without `DBTUI_IT=1` these tests print
`skipped: set DBTUI_IT=1 (see CONTRIBUTING.md)` and pass, so `cargo test` needs no
Docker. To run them you need Docker with the Compose plugin (2.23.1 or newer, for
inline `configs`):

```sh
scripts/it.sh              # every server
scripts/it.sh pg13 pg18    # only these services
scripts/it.sh --down pg18  # stop the containers afterwards
```

The script starts the services of `compose.yaml` and waits for their health checks
(`docker compose up -d --wait`), then runs `cargo test --test 'net_*'` with
`DBTUI_IT=1` and `DBTUI_IT_SERVICES` set to the services it started (tests skip the
servers not listed). It exits with the status of `cargo test`. The containers keep
running between runs, so tests must be repeatable: create objects inside a
transaction that is rolled back, or under names no other test uses.

| Service | Image | Host port |
|---|---|---|
| `pg13` | `postgres:13` | 54313 |
| `pg18` | `postgres:18` | 54318 |
| `mysql80` | `mysql:8.0` | 33080 |
| `mysql84` | `mysql:8.4` | 33084 |
| `mariadb106` | `mariadb:10.6` | 33106 |
| `mariadb114` | `mariadb:11.4` | 33114 |
| `mongo60` | `mongo:6.0` | 27060 |
| `mongo80` | `mongo:8.0` | 27080 |
| `mongo80-rs` | `mongo:8.0`, a replica set of one member | 27081 |
| `ssh-bastion` | built from `tests/docker/sshd` | 2222 |
| `ssh-inner` | the `ssh-bastion` image (built once) | none |

Every server has database `dbtui` and, except `mongo60` and `mongo80-rs` (no
authentication), user `dbtui`; PostgreSQL also has a database `other`. The password,
`p@ss:w/ord ção"'\`, mixes the characters that break naive quoting in URLs, shells and
SQL (`tests/common/net.rs` has it as `PASSWORD`). PostgreSQL runs with TLS on, using the
Debian "snakeoil" self-signed certificate that ships in the image: enough for
`tls = "require"`, which does not verify the certificate. MySQL and MariaDB 11.4 make
their own self-signed certificates, and MariaDB 10.6 gets one generated when its
container starts. Of the MongoDB servers, `mongo60` and `mongo80-rs` run without
authentication (the tests connect with no user and no password), and `mongo80` has user
`dbtui`, defined in `admin`, and TLS optional (`preferTLS`) with the certificate of
`tests/fixtures/tls`, signed by the test CA there (`ca.pem`, for the names `localhost`,
`mongo60`, `mongo80` and `127.0.0.1`). `mongo80-rs` is the one with transactions, which a
standalone server does not have: the tests of a write that is all or nothing need it. Its
health check creates the replica set, whose member is `localhost:27081`: the driver goes
on to that address, so the container listens on the published port. The MongoDB tests
(`tests/net_mongo*.rs`) work in collections named after the test and the process id, which
they drop at the end; `tests/net_cli.rs` and `tests/net_mcp.rs` also run against the three
of them (`scripts/it.sh mongo60 mongo80 mongo80-rs`). The two SSH servers
(`tests/net_ssh.rs`) are OpenSSH on Alpine, built by Compose the first time they start:
user `dbtui` with the same password and the test-only key of `tests/fixtures/ssh`.
`ssh-bastion` reaches every other service by name; `ssh-inner` is not published, so only
a ProxyJump through `ssh-bastion` reaches it. One test restarts `ssh-bastion`
(`docker compose restart`). The CI job `integration` runs `scripts/it.sh --down` on
every pull request and on `main`.

Run the integration tests whenever you change `src/db/` (and before a pull request that
touches a network driver). A single test runs the usual way once the servers are up:

```sh
docker compose up -d --wait pg18
DBTUI_IT=1 DBTUI_IT_SERVICES=pg18 cargo test --test net_pg cancel
```

### SSH tests

- **Services.** `ssh-bastion` (published on `127.0.0.1:2222`) and `ssh-inner` (not
  published) are OpenSSH on Alpine (`tests/docker/sshd`), user `dbtui`, password or key.
  The keys in `tests/fixtures/ssh` are **test-only**: they are public, protect nothing and
  must never be used anywhere else. Their host key is fixed so a restarted server keeps it.
- **In-process server.** `tests/common/ssh_server.rs` is a small `russh` server for the
  cases a real `sshd` cannot give on demand: a refused forward, a hang-up, keyboard-
  interactive rounds, a changed host key. `tests/ssh_tunnel.rs` runs the tunnel against it
  without Docker; `tests/net_ssh.rs` runs against the compose servers.
- **A real alias without touching `~/.ssh`.** Use a fake `HOME`:

  ```sh
  H=$(mktemp -d); mkdir -m 700 $H/.ssh
  cp tests/fixtures/ssh/id_ed25519 $H/.ssh/id && chmod 600 $H/.ssh/id
  : > $H/.ssh/known_hosts
  printf 'Host bast\n  HostName 127.0.0.1\n  Port 2222\n  User dbtui\n  IdentityFile %s/.ssh/id\n  UserKnownHostsFile %s/.ssh/known_hosts\n  LocalForward 33306 mysql84:3306\n' $H $H > $H/.ssh/config
  docker compose up -d --wait ssh-bastion mysql84
  HOME=$H DATABASETUI_HOME=$(mktemp -d) SSH_AUTH_SOCK= cargo run --release
  ```

  Then create a MySQL connection with the tunnel on and `bast` as SSH host: the form fills
  Host and Port from the `LocalForward`, `Ctrl+T` asks about the unknown host key (`y`), and
  `docker compose restart ssh-bastion` makes the next run say `SSH tunnel dropped`.

### Adding a server to the matrix

1. Add a service to `compose.yaml` from the `x-postgres`, `x-mysql`, `x-mariadb` or
   `x-mongo` anchor, with the image tag and a host port that follows the pattern
   (`543NN` for PostgreSQL, `33NNN` for MySQL and MariaDB, `270NN` for MongoDB).
2. Add a `Target` with the same name, engine and port to `PG`, `MY` or `MONGO` in
   `tests/common/net.rs` (and grow the array's length).
3. Add a row to the table above, and run `scripts/it.sh <service>`. Tests that depend on
   the version (features, error texts) branch on the server version they read, not on
   the service name.

The matrix keeps the oldest supported and the newest version of each engine; when the
minimum version changes, change `Product::minimum` in `src/db/types.rs`, the oldest
service and the documentation together (`guides/connections.md`, `guides/explain.md` and
`overview.md` in `docs/en` and `docs/pt-BR`, and the feature list of both READMEs).

### Testing the keyring by hand

Unit and app tests never touch the real keyring (they use `MemorySecretStore`). To check
the real one, start databasetui with a Secret Service running (a desktop session with GNOME
Keyring or KWallet) or on macOS, save a `keyring` connection with a password, quit and
start again: running a query must not ask for the password. Without a Secret Service,
databasetui must warn once that the keyring is unavailable and ask for the password.

## Code conventions

- Code, comments, rustdoc, commit messages and docs are written in English.
- Every `pub` item has a doc comment (`#![warn(missing_docs)]`).
- No `unwrap()`/`expect()` outside tests, except for invariants explained in a comment.
- The UI thread never performs database or network I/O.

## Commits and pull requests

We use [Conventional Commits](https://www.conventionalcommits.org/): `feat:`,
`fix:`, `docs:`, `test:`, `chore:`, `refactor:`, `ci:`.

1. Fork the repository and create a branch.
2. Make focused commits with tests.
3. Open a pull request and fill in the template.
4. CI (fmt, clippy, tests on Linux and macOS, the MSRV 1.94 check, rustdoc, the
   integration tests, cargo-deny, and the installer test with shellcheck) must pass.

### Where CI runs

GitHub's Apple silicon macOS pool (`macos-latest`) often leaves a job waiting 15 minutes
for a runner and then cancels it; the Intel pool (`macos-15-intel`) starts at once but is
slower. So `.github/workflows/ci.yml` runs:

- **Pull requests**: everything. On macOS, `test (macos-latest)` is the required check and
  runs on the Intel pool, so a merge never waits on the Apple silicon pool; `test
  (macos-arm64)` runs the same tests on Apple silicon, the Macs users have, without being
  required. Both run `cargo test` and `scripts/test-install.sh`.
- **A push to `main`** (a merged pull request): the Linux jobs and `test (macos-latest)` on
  the Intel pool, which starts at once and keeps `main`'s cache warm for pull requests (a
  cold Intel build of the tests takes about 15 minutes). Apple silicon is left to the pull
  request, which ran on the same tree, since pull requests are merged by rebase.
- **Every Monday**: everything on `main`, macOS included, to catch a new stable toolchain
  or runner image without waiting for a pull request, and to keep `main`'s caches fresh.

A job that GitHub never handed a runner is cancelled after about 15 minutes with no step
("The job was not acquired by Runner of type hosted"), and the run fails. "Retry unacquired
jobs" (`.github/workflows/retry-unacquired.yml`) starts when a CI or Release run fails,
and re-runs those jobs, at most twice. A real failure is never re-run. See
[docs/RELEASING.md](docs/RELEASING.md#builds-that-never-get-a-runner).

## Adding a database driver

Drivers live in `src/db/` and implement the `Driver` and `Session` traits
described in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

1. Add `src/db/<name>.rs` implementing `Driver` and `Session`. A network driver uses
   `db::net` for value conversion, the password filter, connection-loss detection and
   its cancel side connection.
2. Map native values to the neutral `Value` type; unmapped types become text and
   must never make a query fail. Run user statements through the text protocol and
   metadata through prepared queries with bound parameters.
3. Follow the session rules in `src/db/worker.rs` and `src/db/mod.rs`: one cancel per
   statement generation, `release_policy` for a pending result, `tx_state` kept by a
   `db::tx::Tracker` (or read from the engine), `sync_after`/`sync_state` when the
   state cannot be predicted, and errors mapped to `DbError` (`ConnectionLost`, auth
   failures, error positions relative to the statement).
4. Register the driver kind in `src/db/mod.rs`, and give the server a minimum version
   in `Product::minimum`.
5. Add integration tests (`tests/net_<name>.rs`) and a service to the matrix (see above),
   and document the minimum supported server version.

A driver that does not speak SQL (MongoDB, `src/db/mongo/`) also brings its own
`Language` in `src/lang/` (lexing, statement splitting, the statement under the cursor and
classification for the editor and the worker, with its pure text functions in a module of
its own, like `src/mongo/`) and its own `TextFlavor` in `src/result_text.rs` (how its rows
read in the text view of a result). The `match`es on `Language` show where the SQL-only
features (formatter, `EXPLAIN`, parameters, completion) must answer for it. The rules that
read a statement before it runs do not work for a script, so such a driver judges each
operation as it is about to be sent (`src/db/mongo/barrier.rs`): it refuses what a read-only
session may not do, asks through `SinkMsg::Confirm` on production, and reports what it wrote
in `Session::write_counts`, which the command line and the MCP server use for `atomic`. See
[ARCHITECTURE](docs/ARCHITECTURE.md#mongodb-stage-3).

## The MongoDB driver version

`mongodb` and `mongodb-internal-macros` are pinned to `~3.10.2` in `Cargo.toml`. The 3.10
line's `rustls-tls` uses the `ring` provider; 3.11 hard-codes aws-lc and declares Rust
1.94.1, above our `rust-version`. `mongodb-internal-macros` is pinned too because 3.10.2
asks for `^3.10.2`, which resolves to 3.11.0; a pin only in `Cargo.lock` would be lost at
the next `cargo update`. The system's root certificates reach the driver through a PEM
file (`tlsCAFile`, see [ARCHITECTURE](docs/ARCHITECTURE.md#mongodb-stage-2a)).

Moving to 3.11 or newer needs the upstream driver to offer `ring` again (a pull request
upstream for a ring-based TLS feature, or a user-supplied rustls configuration). Whatever
the version, `scripts/check-tls-deps.sh` must stay clean: it fails when `aws-lc-rs`,
`aws-lc-sys`, `openssl-sys` or `openssl` enter the dependency tree, and it runs in CI on
every pull request and for every release target. Check `rust-version` of the new
dependencies with `cargo +1.94 check --all-targets --locked`.

The MongoDB integration tests use the test-only certificates of `tests/fixtures/tls`:
`ca.pem` (the test CA, whose key was deleted) and `server.pem` (the server's certificate
and key, EC P-256, valid for 100 years, for `localhost`, `127.0.0.1`, `mongo60` and
`mongo80`). They are public and protect nothing. To add a name, regenerate both with
`tests/fixtures/tls/generate.sh` (it needs `openssl`) and commit them together.

## EXPLAIN and the formatter: fixtures and benches

The plan converters (`src/plan`) are written against real server output stored in
`tests/fixtures/plan/`. `scripts/capture-plans.sh [service...]` runs the queries on the
compose services and rewrites those files, so a new server version is a new capture and a
new fixture, not a guess. A conversion that needs a change gets a fixture first.

The formatter (`src/format`) must keep one property: the guard accepts what it produces
and puts back what it refuses, so a change to the layout rules never changes a token. The
property tests in `src/format` try to break it; add the input that broke yours. Two ignored
benches hold the budgets in a release build, and you should run them when you touch the
editor's token cache (`src/editor/tokens.rs`, `sql::lexer`) or the formatter:

```sh
cargo test --release --test editor_bench -- --ignored --nocapture  # a key in 10,000 lines: 1 ms
cargo test --release --test format_bench -- --ignored --nocapture  # format 10,000 lines: 100 ms
```

See "EXPLAIN and formatting (M7)" in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Startup: the benchmark

The first frame must be on screen in under 200 ms (median) with a heavy profile: 20
restored tabs (five files of 10,000 lines), 5,000 history entries, 200 connections,
2,000 workspace files, 300 snippets and a `config.toml` with 50 keys and a theme.
`tests/startup_bench.rs` writes that profile (`tests/common/heavy_home.rs`, through the
app's own types, so it follows format changes) into a temporary `DATABASETUI_HOME`, runs
the release binary ten times in a pseudo-terminal that answers like a terminal, and prints
the minimum, median and maximum time from launch to the first frame, for the heavy and
an empty profile, with the terminal queries it saw. A second test checks that the app
still opens, and stays up, when the terminal answers nothing. Unix only:

```sh
cargo test --release --test startup_bench -- --ignored --nocapture
```

Run it when you change what `main` or `App::new` do before the first frame. Nothing
there may touch the network or the keyring, read in proportion to the history, or ask
the terminal anything; work that takes more than about 1 ms with the heavy profile goes
after the first frame (`App::finish_startup`) or to a thread. See "Startup" in
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Autocomplete: the bench, keywords, functions and snippets

The completion core (`src/sql/complete`) is pure and has a time budget: one list must
take 5 ms or less on a catalog of 10,000 tables with 20 columns each. The ignored test
`tests/complete_bench.rs` measures it in a release build (it also prints the cost of the
index rebuild and of several typical requests):

```sh
cargo test --release --test complete_bench -- --ignored --nocapture
```

Run it when you change `sql::complete`, `metadata::Catalog` or `fuzzy`. See
"Completion (M6)" in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for how the pieces fit.

**Keywords and functions.** The lists live in `src/sql/complete/dialect/words.rs`:

- `GENERIC_KEYWORDS` and `GENERIC_FUNCTIONS` apply to every dialect; `PG_*`, `MYSQL_*`
  and `SQLITE_*` add to them. Add a word to the narrowest list that is right. A keyword
  is written in uppercase and may be several words (`"GROUP BY"`); a function is
  `(name, signature)` with the name lowercase, and the signature is shown as the detail
  (`"(* | expr)"`).
- The `*_RESERVED` lists decide which names are quoted on insertion. They are uppercase and
  sorted, taken from the vendor's documentation (on MySQL the list is the union of MySQL
  8.4 and MariaDB, so one quoting rule is safe for both).
- `src/sql/complete/dialect.rs` has tests that keep the lists sorted, uppercase and
  free of duplicates; run `cargo test -p databasetui dialect` after editing them.

**Built-in snippets.** Add a row to `SOURCES` in `src/snippets/builtin.rs`: the prefix, the
body (`$N`, `${N:default}`, `$0`; see `docs/en/guides/autocomplete-snippets.md`) and a `Msg`
for its description. Add the `Msg` with both translations (see below), add the prefix to the
expected list in `all_builtins_parse` and a row to the table of built-in snippets in
`docs/en/guides/autocomplete-snippets.md` and `docs/pt-BR/guides/autocomplete-snippets.md`.
Prefer a short prefix nobody types as a word on its own, since a prefix followed by `Tab`
expands wherever snippets are offered.

## Adding or changing UI text

All visible text goes through `src/i18n.rs`; never put string literals in UI code.

1. Add a variant to the `Msg` enum.
2. Add both translations (`en` and `pt-BR`) to the `match` in `tr`. The compiler
   rejects a missing one.
3. Use `tr(Msg::...)`, or `trf` for `{name}` placeholders.

## Adding or changing a shortcut

Shortcuts live in `src/app/keys.rs` (see "Actions and key bindings" in
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)).

1. Add an `Action` variant, list it in `Action::ALL`, give it a title in
   `Action::title` (a `Msg` with both translations) and a `config_name` (its name in the
   `[keys]` tables of `config.toml`, unique within its table). Titles must be distinct in
   every locale, since the command palette lists them all.
2. Add a `DefaultBinding` to `DEFAULT_BINDINGS` with its scope, and handle the action in
   `App::dispatch`. Default bindings must not conflict (a test checks it).
   Scopes are `Global` (always; give it a `Ctrl`, `Alt` or F key so it never steals a
   key the vim engine types or uses), `OutsideEditor`, or `Panel(Files | Databases |
   Result | Output)` for a key that only acts with that panel focused (plain letters are
   fine there). Wrap the binding in `standard_only(…)` when vim needs the key for itself,
   as `Esc` back to the editor does. An action run from the palette must work too: a
   panel action shows and focuses its panel and acts on its selection.
3. An action with no shortcut (reached from the palette only) goes in
   `Action::PALETTE_ONLY` instead of `DEFAULT_BINDINGS`.
4. Update the shortcut tables in `docs/en/reference/shortcuts.md` and
   `docs/pt-BR/reference/shortcuts.md` (the help and the shortcuts reference group
   actions that share an `Action::help_title` in one row) and the "Configurable names"
   tables in `docs/en/customization/remapping-keys.md` and
   `docs/pt-BR/customization/remapping-keys.md`; the `docs_shortcuts` tests fail when a
   binding or a name is missing from them.

Panel movement keys (arrows, `PgUp`/`PgDn`, `Home`/`End`, and `h j k l`, `gg`, `G` and
counts with vim) are not actions: they go through `app::nav` (`NavKeys::translate`) and
each panel's `nav` method. A new move needs a `Nav` variant, a row in `NAV_HELP` (the
standard and the vim keys, shown in the help's Navigation section and checked against
the shortcuts reference), and handling in every panel's `nav`. The vim editor commands listed in the
help come from `VIM_HELP` in `src/app/keys.rs`; a new vim command belongs in
`src/editor/vim/` with a table test in `src/editor/vim/tests.rs`, and in `VIM_HELP` (and
the Vim table of the shortcuts reference) when it is worth listing. The completion list's
keys are `COMPLETION_HELP` in the same file, which the help and the shortcuts reference
follow too.

## The installer and the release workflow

`install.sh` is POSIX `sh` and must stay clean under [shellcheck](https://www.shellcheck.net),
like every script in `scripts/`. `scripts/test-install.sh` builds a fake release in a
temporary directory (one archive per target, packaged like the real ones, and a
`SHA256SUMS`), runs the installer against it through `file://`, and checks the install
and the binary's `--version`, every supported platform and unknown ones (a fake `uname`),
a wrong or missing checksum (nothing installed), exact-name matching in `SHA256SUMS`,
archives with unexpected members, a missing `curl`, a truncated copy of the script (it
must run nothing: everything is in `main`, called on the last line), paths with spaces, a
directory that cannot be written, bad options, and that `sudo` is never called. It needs no network and runs on Linux and macOS:

```sh
shellcheck install.sh scripts/*.sh
scripts/test-install.sh            # SH=dash or SH=bash to pick the shell
```

The CI's `install-script` job runs both on Ubuntu; on macOS, the `test (macos-…)` jobs run
`scripts/test-install.sh`. A change to
`release.yml`, `install.sh`, `scripts/test-install.sh`, `scripts/release-notes.sh`,
`Cargo.toml` or `Cargo.lock` also runs the release workflow as a dry run on the pull
request: it builds and packages every target and keeps the archives as workflow
artifacts, without creating a release. Merging a pull request that changes the version
in `Cargo.toml` publishes the release (`tag-release.yml`). See
[docs/RELEASING.md](docs/RELEASING.md).

## License

By contributing you agree that your work is dual licensed under MIT OR Apache-2.0.
