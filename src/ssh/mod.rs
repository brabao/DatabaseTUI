//! SSH tunnels: the process environment SSH needs ([`SshEnv`]), the errors
//! ([`SshError`]), an OpenSSH-compatible `ssh_config` resolver ([`config`]),
//! host key checks against `known_hosts` ([`known_hosts`]), the questions
//! asked during a login ([`prompt`]), a time limit that pauses while one
//! waits ([`deadline`]), private key files ([`keys`]), the authentication
//! order ([`auth`]) and the login to one SSH server ([`hop`]).

pub mod auth;
pub mod config;
pub mod deadline;
pub mod env;
pub mod error;
pub mod hop;
pub mod keys;
pub mod known_hosts;
pub mod prompt;

pub use env::SshEnv;
pub use error::{HopLabel, HostKeyChange, Method, SshError};
pub use prompt::{PromptAnswer, PromptRequest, Prompter};
