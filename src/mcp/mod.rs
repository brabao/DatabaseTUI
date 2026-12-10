//! `databasetui mcp`: the saved connections served to MCP clients over
//! standard input and output, on the same core as the CLI
//! ([`crate::headless`]). Design: `docs/superpowers/specs/2026-12-10-mcp-local-design.md`.

pub mod access;
pub mod reply;
pub mod sessions;
pub mod tools;
