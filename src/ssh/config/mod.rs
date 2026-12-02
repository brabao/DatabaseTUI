//! An OpenSSH-compatible `ssh_config` resolver (`ssh_config(5)` of OpenSSH
//! 9.x), our own code.
//!
//! [`resolve`] reads the user's file, then the system's, and returns what
//! applies to one host as a [`ResolvedHost`]:
//! - the first value obtained for a keyword wins (the form's fields come
//!   first, like `ssh -l -p -i`); `IdentityFile`, `CertificateFile` and
//!   `LocalForward` accumulate;
//! - `Host` patterns use `*` and `?` and ignore case, as in OpenSSH
//!   (which lowercases the host); a pattern starting with `!` that
//!   matches excludes the block;
//! - `Match` supports `all`, `host`, `originalhost`, `user` and
//!   `localuser` (each may be negated with `!`). `host` matches the
//!   `HostName` set by an earlier line (with `%h` expanded), or the alias
//!   when none was; `originalhost` matches the alias as typed; `user` the
//!   remote user obtained so far (or the local user). `canonical` and
//!   `final` are true: hosts are never canonicalized, so the single pass
//!   made here is the final one. Other criteria (`exec`, `localnetwork`,
//!   `tagged`, unknown ones) make the block not apply, with a warning when
//!   the supported criteria of the line matched;
//! - `Include` paths are globbed (`*`, `?`) and sorted; relative ones live
//!   in `~/.ssh` (user file) or the system file's directory. An `Include`
//!   inside a block that does not apply is read with every `Host`/`Match`
//!   of it not matching, and a `Match`/`Host` inside an included file does
//!   not change the state of the including file. At most 16 levels; a
//!   cycle is an error;
//! - tokens (`%%`, `%h`, `%p`, `%r`, `%u`, `%n`, `%d`, `%l`, `%L`, `%i`,
//!   `%k`, `%j`), `~` and `${VAR}` where OpenSSH expands them; `%C` is not
//!   supported yet;
//! - keywords this crate does not support but that would change the
//!   connection (`ControlMaster`, `ControlPath`, `ProxyUseFdpass`,
//!   `CanonicalizeHostname`) give warnings; `RevokedHostKeys` and
//!   `KnownHostsCommand` (anything but `none`) are errors, since they decide
//!   host key trust and nothing here consults them; other keywords (`GSSAPIAuthentication` among them) are
//!   ignored.
//!
//! Lines OpenSSH would reject never fall back to something weaker. A
//! broken `Host`, `Match` or `Include` line, and a value that cannot be
//! used (or expanded) for `HostName`, `Port`, `ProxyJump`, `ProxyCommand`,
//! `UserKnownHostsFile` or `StrictHostKeyChecking` in a block that
//! applies, are [`SshError::Config`] errors. Other unusable values give a
//! warning and the line is skipped; a keyword without a value or with an
//! unterminated quote warns even in a block that does not apply.
//!
//! Files are read through a small `ConfigFiles` trait, so the resolver is a
//! pure function of the files' contents.

mod parse;
mod resolve;
#[cfg(test)]
mod tests;

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{SshEnv, SshError};

/// The fields of the connection form that override `ssh_config`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overrides {
    /// The remote user (`ssh -l`).
    pub user: Option<String>,
    /// The SSH port (`ssh -p`).
    pub port: Option<u16>,
    /// A private key tried before the config's (`ssh -i`).
    pub identity_file: Option<PathBuf>,
}

/// One private key file to try.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityFile {
    /// The key's path, expanded.
    pub path: PathBuf,
    /// `true` when it was named (form or `IdentityFile`), `false` for the
    /// defaults (`~/.ssh/id_*`), which are skipped quietly when missing.
    pub explicit: bool,
}

/// Where the SSH agent is (`IdentityAgent`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentSource {
    /// `SSH_AUTH_SOCK` ([`SshEnv::agent_socket`]).
    Default,
    /// This socket.
    Path(PathBuf),
    /// No agent (`IdentityAgent none`).
    Disabled,
}

/// One `ProxyJump` hop, `[user@]host[:port]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JumpSpec {
    /// The user, if given.
    pub user: Option<String>,
    /// The host (an alias resolved again through `ssh_config`).
    pub host: String,
    /// The port, if given.
    pub port: Option<u16>,
}

/// How the connection reaches the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Proxy {
    /// Straight TCP.
    Direct,
    /// Through these hops, first to last (`ProxyJump`).
    Jump(Vec<JumpSpec>),
    /// Through this command's stdin/stdout (`ProxyCommand`), tokens
    /// expanded; run with `sh -c`.
    Command(String),
}

/// What to do with a host key that is not in `known_hosts`
/// (`StrictHostKeyChecking`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrictMode {
    /// Ask the user (`ask`, the default).
    Ask,
    /// Refuse (`yes`).
    Yes,
    /// Save it without asking (`accept-new`, and also `no`/`off`).
    AcceptNew,
}

/// The authentication methods allowed and their order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Methods {
    /// `PubkeyAuthentication`.
    pub pubkey: bool,
    /// `KbdInteractiveAuthentication`.
    pub kbd_interactive: bool,
    /// `PasswordAuthentication`.
    pub password: bool,
    /// `PreferredAuthentications`, lowercase; by default `publickey`,
    /// `keyboard-interactive`, `password`.
    pub preferred: Vec<String>,
}

/// A config line that was ignored or only partly understood.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigWarning {
    /// The file.
    pub file: PathBuf,
    /// The 1-based line (0 for the form's fields).
    pub line: usize,
    /// What happened (localized).
    pub message: String,
}

/// Everything `ssh_config` says about one host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedHost {
    /// The host as typed.
    pub alias: String,
    /// The host to connect to (`HostName`, else the alias).
    pub hostname: String,
    /// The SSH port.
    pub port: u16,
    /// The remote user.
    pub user: String,
    /// The name to look up in `known_hosts` instead of `hostname`.
    pub host_key_alias: Option<String>,
    /// The private keys to try, in order.
    pub identity_files: Vec<IdentityFile>,
    /// Certificates to try with the keys (`CertificateFile`).
    pub certificate_files: Vec<PathBuf>,
    /// Only use the agent's keys that match an identity file.
    pub identities_only: bool,
    /// Where the agent is.
    pub identity_agent: AgentSource,
    /// How the host is reached.
    pub proxy: Proxy,
    /// The user `known_hosts` files; new keys go to the first one.
    pub user_known_hosts: Vec<PathBuf>,
    /// The system `known_hosts` files.
    pub global_known_hosts: Vec<PathBuf>,
    /// What to do with an unknown host key.
    pub strict: StrictMode,
    /// Hash the names of new `known_hosts` lines.
    pub hash_known_hosts: bool,
    /// The authentication methods.
    pub methods: Methods,
    /// Never ask the user anything but host keys (`BatchMode`).
    pub batch_mode: bool,
    /// How many passwords to try (`NumberOfPasswordPrompts`).
    pub password_prompts: u32,
    /// The limit for each network step, if the config sets one.
    pub connect_timeout: Option<Duration>,
    /// The keepalive interval (`ServerAliveInterval`, 30 s by default);
    /// zero turns keepalives off.
    pub alive_interval: Duration,
    /// Missed keepalives before the connection is dropped
    /// (`ServerAliveCountMax`).
    pub alive_count: u32,
    /// The destinations of the `LocalForward` lines (`host`, `port`).
    pub local_forwards: Vec<(String, u16)>,
    /// Lines that were ignored or only partly understood.
    pub warnings: Vec<ConfigWarning>,
}

/// Resolves `host` (an alias or a host name) through the user's and the
/// system's `ssh_config`, with the form's `ov` first. Reads the files
/// (blocking I/O): call it off the UI thread.
pub fn resolve(host: &str, ov: &Overrides, env: &SshEnv) -> Result<ResolvedHost, SshError> {
    resolve::resolve_in(host, ov, env, &DiskFiles)
}

/// The destination of the first `LocalForward` (`[bind:]port host:port`),
/// which suggests the database's host and port; forwards of Unix sockets
/// are not listed.
pub fn local_forward_target(r: &ResolvedHost) -> Option<(String, u16)> {
    r.local_forwards.first().cloned()
}

/// Where the resolver gets config files from.
pub(crate) trait ConfigFiles {
    /// The file's bytes; `Ok(None)` when it does not exist or is a
    /// directory.
    fn read(&self, path: &Path) -> io::Result<Option<Vec<u8>>>;
    /// The names in directory `dir` (empty when it is not one).
    fn list_dir(&self, dir: &Path) -> Vec<String>;
}

/// The real file system.
struct DiskFiles;

impl ConfigFiles for DiskFiles {
    fn read(&self, path: &Path) -> io::Result<Option<Vec<u8>>> {
        match std::fs::read(path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(_) if path.is_dir() => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn list_dir(&self, dir: &Path) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        entries
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .collect()
    }
}
