//! The CLI mode's core, without any UI: errors, access rules, connection
//! targets and passwords, and running statements. The `databasetui`
//! commands (`crate::cli`) are its first front end; the MCP server will be
//! the second.

pub mod access;
pub mod error;
pub mod password;
pub mod run;
pub mod target;

pub use error::{CliError, ErrorCode};
