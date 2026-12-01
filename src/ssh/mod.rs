//! SSH tunnels: the process environment SSH needs ([`SshEnv`]), the errors
//! ([`SshError`]) and an OpenSSH-compatible `ssh_config` resolver
//! ([`config`]).

pub mod config;
pub mod env;
pub mod error;

pub use env::SshEnv;
pub use error::{HopLabel, HostKeyChange, Method, SshError};
