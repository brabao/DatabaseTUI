# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Crate scaffold, open source foundation, i18n (`en`, `pt-BR`) and application paths.
- Milestone M1: terminal UI with Files, Databases, Result and Output panels, and focus/panel toggles.
- SQL editor tabs with syntax highlighting, files in a workspace folder, and per-tab connections.
- SQLite support: saved connections (no passwords), metadata tree (tables, views, columns, keys, indexes).
- Run the statement under the cursor or a selection, with cancellation and a paged result grid (500 rows per page).
- Execution history in the Output panel, persisted in `history.sqlite` (5,000 entries).
- Help dialog and status bar generated from the global shortcut table.
- `scripts/demo-db.sh` and `examples/demo_db.rs` to create a demo SQLite database.
- One Result tab per statement of a multi-statement run that returns rows or fails,
  switched with `[` / `]`.

### Changed

- Dates and times use `jiff` instead of the unmaintained `chrono` (RUSTSEC-2026-0543).
- `F1`–`F4` / `Alt+1`–`Alt+4` show and focus a hidden panel, focus a visible one and hide
  it only when it already has focus.
- The help dialog also lists the Files, Databases and Output keys, and scrolls.
- The Output shows the date of entries from previous days.
- The minimum supported Rust version is declared (`rust-version = "1.94"`).

### Fixed

- A multi-statement run no longer stalls behind a paged `SELECT` that is not its last
  statement: that query stops at its first page and the following statements run.
  Scrolling to its end never asks for more rows, and the editor tab keeps showing the
  run as busy (`▶`) until the following statements have run.
- A connection failure is recorded in the Output instead of being lost.
- The Result title reads `500+ rows` like the Output, keeps the `+` after `F9` stops a
  paged result, and no longer shows `0 ms` while the time is unknown.
- SQLite paths in the connection form expand a leading `~` and are made absolute.
- Saving a file deleted outside dbtui recreates it; saves keep the file's permissions
  and never write through a leftover temporary file.
- Metadata errors in the Databases tree are localized.
- A paged query recorded in the Output at its first page is updated with its final
  outcome (row count, error, or stop), and a write with `RETURNING` followed by other
  statements records its rows affected instead of the rows shown.
