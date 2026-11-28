# DatabaseTUI

A fast terminal database client with a DataGrip-like workflow, written in Rust with
[ratatui](https://ratatui.rs). The binary is called `dbtui`.

> **Status: early development.** Nothing is usable yet.

Planned features: SQL editor tabs with a standard or vim keymap, a result grid with
paging, a database tree, an execution history, and support for SQLite, PostgreSQL,
MySQL and MariaDB.

Also available in: [Português (Brasil)](docs/README.pt-BR.md).

## Roadmap

| Milestone | Goal |
|---|---|
| M1 | Foundation and end-to-end SQLite: panels, editor tabs, run the statement under the cursor, paged result grid, history |
| M2 | Editor and result productivity: copy/export, search/replace, command palette, session restore |
| M3 | Vim mode |
| M4 | PostgreSQL, MySQL and MariaDB |
| M5 | SSH tunnel |
| M6 | Autocomplete and snippets |
| M7 | EXPLAIN and SQL formatting |
| M8 | Polish: mouse, themes, remappable keys, packaging |

## Build and test

```sh
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

See [CONTRIBUTING.md](CONTRIBUTING.md) and [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT)
at your option.
