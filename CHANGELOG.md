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
