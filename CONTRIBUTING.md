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
4. CI (fmt, clippy, tests on Linux and macOS, cargo-deny) must pass.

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
   `Action::title` (a `Msg` with both translations).
2. Add a `Binding` to `BINDINGS` with its scope, and handle the action in `App::dispatch`.
3. Update the shortcut tables in `README.md` and `docs/README.pt-BR.md`; the
   `readme_shortcuts` tests fail when a binding is missing from them.

## License

By contributing you agree that your work is dual licensed under MIT OR Apache-2.0.
