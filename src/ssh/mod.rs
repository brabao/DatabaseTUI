//! SSH tunnels: the process environment SSH needs ([`SshEnv`]), the errors
//! ([`SshError`]), an OpenSSH-compatible `ssh_config` resolver ([`config`])
//! and host key checks against `known_hosts` ([`known_hosts`]).

pub mod config;
pub mod env;
pub mod error;
pub mod known_hosts;

pub use env::SshEnv;
pub use error::{HopLabel, HostKeyChange, Method, SshError};
