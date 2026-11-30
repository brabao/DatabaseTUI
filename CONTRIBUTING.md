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
```

All three must be clean. Update `CHANGELOG.md` under `[Unreleased]`.

## Integration tests

The PostgreSQL, MySQL and MariaDB drivers are tested against real servers in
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

Every server has user `dbtui` and database `dbtui`; PostgreSQL also has a database
`other`. The password, `p@ss:w/ord ção"'\`, mixes the characters that break naive
quoting in URLs, shells and SQL (`tests/common/net.rs` has it as `PASSWORD`).
PostgreSQL runs with TLS on, using the Debian "snakeoil" self-signed certificate that
ships in the image: enough for `tls = "require"`, which does not verify the
certificate. MySQL and MariaDB 11.4 make their own self-signed certificates, and
MariaDB 10.6 gets one generated when its container starts. The CI job `integration` runs `scripts/it.sh --down` on every pull
request and on `main`.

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
4. CI (fmt, clippy, tests on Linux and macOS, the integration tests, cargo-deny) must
   pass.

## Adding a database driver

Drivers live in `src/db/` and implement the `Driver` and `Session` traits
described in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

1. Add `src/db/<name>.rs` implementing `Driver` and `Session`.
2. Map native values to the neutral `Value` type; unmapped types become text and
   must never make a query fail.
3. Register the driver kind in `src/db/mod.rs`.
4. Add integration tests, and document the minimum supported server version.

## Adding or changing UI text

All visible text goes through `src/i18n.rs`; never put string literals in UI code.

1. Add a variant to the `Msg` enum.
2. Add both translations (`en` and `pt-BR`) to the `match` in `tr`. The compiler
   rejects a missing one.
3. Use `tr(Msg::...)`, or `trf` for `{name}` placeholders.

## Adding or changing a shortcut

Shortcuts live in `src/app/keys.rs` (see "Actions and key bindings" in
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)).

1. Add an `Action` variant, list it in `Action::ALL` and give it a title in
   `Action::title` (a `Msg` with both translations). Titles must be distinct in every
   locale, since the command palette lists them all.
2. Add a `Binding` to `BINDINGS` with its scope, and handle the action in `App::dispatch`.
   Scopes are `Global` (always; give it a `Ctrl`, `Alt` or F key so it never steals a
   key the vim engine types or uses), `OutsideEditor`, or `Panel(Files | Databases |
   Result | Output)` for a key that only acts with that panel focused (plain letters are
   fine there). Wrap the binding in `standard_only(…)` when vim needs the key for itself,
   as `Esc` back to the editor does. An action run from the palette must work too: a
   panel action shows and focuses its panel and acts on its selection.
3. An action with no shortcut (reached from the palette only) goes in
   `Action::PALETTE_ONLY` instead of `BINDINGS`.
4. Update the shortcut tables in `README.md` and `docs/README.pt-BR.md` (the help and
   the README group actions that share an `Action::help_title` in one row); the
   `readme_shortcuts` tests fail when a binding is missing from them.

Panel movement keys (arrows, `PgUp`/`PgDn`, `Home`/`End`, and `h j k l`, `gg`, `G` and
counts with vim) are not actions: they go through `app::nav` (`NavKeys::translate`) and
each panel's `nav` method. A new move needs a `Nav` variant, a row in `NAV_HELP` (the
standard and the vim keys, shown in the help's Navigation section and checked against
the README), and handling in every panel's `nav`. The vim editor commands listed in the
help come from `VIM_HELP` in `src/app/keys.rs`; a new vim command belongs in
`src/editor/vim/` with a table test in `src/editor/vim/tests.rs`, and in `VIM_HELP` (and
the README's Vim table) when it is worth listing.

## License

By contributing you agree that your work is dual licensed under MIT OR Apache-2.0.
