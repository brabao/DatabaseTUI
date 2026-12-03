//! SSH errors and the label of one hop, as the Output shows them.

use std::fmt;
use std::path::{Path, PathBuf};

use crate::i18n::{tr, trf, Msg};

/// One SSH server on the way to the database, as `user@host:port` (the
/// host in brackets when it is an IPv6 address), plus ` via {via}` when the
/// connection goes through other hops first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HopLabel {
    /// The user the hop logs in as.
    pub user: String,
    /// The host name or address connected to.
    pub host: String,
    /// The SSH port.
    pub port: u16,
    /// The first hop in front of this one, if any (`ProxyJump`).
    pub via: Option<String>,
}

impl fmt::Display for HopLabel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.host.contains(':') {
            write!(f, "{}@[{}]:{}", self.user, self.host, self.port)?;
        } else {
            write!(f, "{}@{}:{}", self.user, self.host, self.port)?;
        }
        if let Some(via) = &self.via {
            write!(f, " via {via}")?;
        }
        Ok(())
    }
}

/// One authentication method that was tried on a hop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Method {
    /// A key held by the SSH agent (one entry per key).
    Agent,
    /// A private key file.
    Key(PathBuf),
    /// A private key file with its certificate.
    Certificate(PathBuf),
    /// Keyboard-interactive (PAM prompts, 2FA).
    KeyboardInteractive,
    /// Password.
    Password,
}

/// A host key that differs from the one in `known_hosts`
/// ([`SshError::HostKeyChanged`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKeyChange {
    /// The `known_hosts` file with the old key.
    pub file: PathBuf,
    /// The line of the old key in `file`.
    pub line: usize,
    /// The fingerprint the server sent.
    pub fingerprint: String,
    /// The fingerprints `known_hosts` has for the host.
    pub known: Vec<String>,
}

/// Why an SSH tunnel could not be set up or went down. Its `Display` is
/// English only and meant for logs; [`SshError::localized`] is the text
/// the user sees.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SshError {
    /// An `ssh_config` file is invalid (not UTF-8, unreadable, `Include`
    /// cycle or too deep).
    #[error("{}", located(file, *line, message))]
    Config {
        /// The file at fault.
        file: PathBuf,
        /// The 1-based line at fault, when there is one.
        line: Option<usize>,
        /// What is wrong (localized).
        message: String,
    },
    /// The hop's host name could not be resolved.
    #[error("{hop}: cannot resolve: {message}")]
    Resolve {
        /// The hop.
        hop: HopLabel,
        /// Why (from the resolver).
        message: String,
    },
    /// The hop could not be reached (refused, unreachable, timed out).
    #[error("{hop}: cannot connect: {message}")]
    Connect {
        /// The hop.
        hop: HopLabel,
        /// Why (from the OS or the timeout).
        message: String,
    },
    /// The hop's `ProxyCommand` exited.
    #[error("{hop}: ProxyCommand exited ({status:?}): {stderr}")]
    ProxyCommand {
        /// The hop.
        hop: HopLabel,
        /// The exit code; `None` when the process had none (killed by a
        /// signal).
        status: Option<i32>,
        /// The last lines the process wrote to stderr.
        stderr: String,
    },
    /// The hop's host key differs from the one in `known_hosts`.
    #[error("{hop}: host key changed ({}); {}:{} has {}", change.fingerprint, change.file.display(), change.line, change.known.join(", "))]
    HostKeyChanged {
        /// The hop.
        hop: HopLabel,
        /// What the server sent and what `known_hosts` has (boxed: it
        /// would make every `SshError` twice as large).
        change: Box<HostKeyChange>,
    },
    /// The hop's host key is marked `@revoked` in `known_hosts`.
    #[error("{hop}: host key {fingerprint} is revoked")]
    HostKeyRevoked {
        /// The hop.
        hop: HopLabel,
        /// The fingerprint the server sent.
        fingerprint: String,
    },
    /// The hop's host key is unknown and `StrictHostKeyChecking` is `yes`.
    #[error("{hop}: host key {fingerprint} is unknown (strict checking)")]
    HostKeyUnknown {
        /// The hop.
        hop: HopLabel,
        /// The fingerprint the server sent.
        fingerprint: String,
    },
    /// The user did not trust the hop's unknown host key.
    #[error("{hop}: host key not trusted")]
    HostKeyRejected {
        /// The hop.
        hop: HopLabel,
    },
    /// Every authentication method failed.
    #[error(
        "{hop}: authentication failed (tried {tried:?}{}{})",
        if *too_many { "; too many attempts" } else { "" },
        if *non_interactive { "; questions not allowed" } else { "" }
    )]
    AuthFailed {
        /// The hop.
        hop: HopLabel,
        /// What was tried, in order.
        tried: Vec<Method>,
        /// The server closed the login after too many attempts (the text
        /// suggests `IdentitiesOnly`).
        too_many: bool,
        /// A passphrase, password or keyboard-interactive round was needed
        /// but `BatchMode yes` or `secrets = none` forbids asking (the text
        /// says so).
        non_interactive: bool,
    },
    /// The SSH agent could not be used (a warning: login goes on without
    /// it).
    #[error("agent: {message}")]
    Agent {
        /// Why.
        message: String,
    },
    /// The last hop refused to open the channel to the database.
    #[error("forward to {db_host}:{db_port} refused: {reason}")]
    ForwardRefused {
        /// The database host, as seen from the last hop.
        db_host: String,
        /// The database port.
        db_port: u16,
        /// The server's reason.
        reason: String,
    },
    /// The private socket directory or socket could not be used.
    #[error("local socket {}: {message}", path.display())]
    LocalSocket {
        /// The directory or socket at fault.
        path: PathBuf,
        /// Why.
        message: String,
    },
    /// A feature the tunnel does not support.
    #[error("unsupported: {0}")]
    Unsupported(&'static str),
    /// The tunnel went down.
    #[error("tunnel lost: {message}")]
    Lost {
        /// Why.
        message: String,
    },
    /// The server closed the login while a question waited for the user
    /// (`LoginGraceTime`).
    #[error("{hop}: the server gave up waiting for the login")]
    ServerGaveUp {
        /// The hop.
        hop: HopLabel,
    },
    /// The user declined a question of the hop's login (a passphrase, a
    /// password, a keyboard-interactive round), and the login then failed:
    /// the connection was given up, not refused.
    #[error("{hop}: a login question was declined")]
    Declined {
        /// The hop.
        hop: HopLabel,
    },
    /// A connection that may not ask anything (a background load) found
    /// no tunnel ready for it, and does not start one
    /// ([`Tunnels::lease_existing`](super::Tunnels::lease_existing)).
    #[error("the SSH tunnel is not open")]
    NotEstablished,
}

impl SshError {
    /// Localized, user-facing text: `SSH {hop}: …` for errors of one hop,
    /// `SSH: …` for the others.
    pub fn localized(&self) -> String {
        match self {
            SshError::Config {
                file,
                line,
                message,
            } => plain(&located(file, *line, message)),
            SshError::Resolve { hop, message } => {
                hopped(hop, &trf(Msg::SshResolveFailed, &[("msg", message)]))
            }
            SshError::Connect { hop, message } => {
                hopped(hop, &trf(Msg::SshConnectFailed, &[("msg", message)]))
            }
            SshError::ProxyCommand {
                hop,
                status,
                stderr,
            } => {
                let mut text = match status {
                    Some(code) => trf(Msg::SshProxyCommandExit, &[("code", code)]),
                    None => tr(Msg::SshProxyCommandKilled).to_string(),
                };
                let stderr = stderr.trim_end();
                if !stderr.is_empty() {
                    text.push('\n');
                    text.push_str(stderr);
                }
                hopped(hop, &text)
            }
            SshError::HostKeyChanged { hop, change } => hopped(
                hop,
                &trf(
                    Msg::SshHostKeyChanged,
                    &[
                        ("fingerprint", &change.fingerprint),
                        ("file", &change.file.display()),
                        ("line", &change.line),
                        ("known", &change.known.join(", ")),
                    ],
                ),
            ),
            SshError::HostKeyRevoked { hop, fingerprint } => hopped(
                hop,
                &trf(Msg::SshHostKeyRevoked, &[("fingerprint", fingerprint)]),
            ),
            SshError::HostKeyUnknown { hop, fingerprint } => hopped(
                hop,
                &trf(Msg::SshHostKeyUnknown, &[("fingerprint", fingerprint)]),
            ),
            SshError::HostKeyRejected { hop } => hopped(hop, tr(Msg::SshHostKeyRejected)),
            SshError::AuthFailed {
                hop,
                tried,
                too_many,
                non_interactive,
            } => {
                let mut text = if tried.is_empty() {
                    tr(Msg::SshAuthNothingTried).to_string()
                } else {
                    trf(Msg::SshAuthFailed, &[("tried", &tried_list(tried))])
                };
                if *too_many {
                    text.push_str("; ");
                    text.push_str(tr(Msg::SshAuthTooMany));
                }
                if *non_interactive {
                    text.push_str("; ");
                    text.push_str(tr(Msg::SshAuthNonInteractive));
                }
                hopped(hop, &text)
            }
            SshError::Agent { message } => plain(&trf(Msg::SshAgentFailed, &[("msg", message)])),
            SshError::ForwardRefused {
                db_host,
                db_port,
                reason,
            } => plain(&trf(
                Msg::SshForwardRefused,
                &[("host", db_host), ("port", db_port), ("reason", reason)],
            )),
            SshError::LocalSocket { path, message } => plain(&trf(
                Msg::SshLocalSocket,
                &[("path", &path.display()), ("msg", message)],
            )),
            SshError::Unsupported(what) => plain(&trf(Msg::SshUnsupported, &[("what", what)])),
            SshError::Lost { message } => trf(Msg::SshLost, &[("msg", message)]),
            SshError::ServerGaveUp { hop } => hopped(hop, tr(Msg::SshServerGaveUp)),
            SshError::Declined { hop } => hopped(hop, tr(Msg::SshDeclined)),
            SshError::NotEstablished => tr(Msg::SshNotEstablished).to_string(),
        }
    }
}

/// `file:line: message`, or `file: message` without a line.
fn located(file: &Path, line: Option<usize>, message: &str) -> String {
    match line {
        Some(line) => format!("{}:{line}: {message}", file.display()),
        None => format!("{}: {message}", file.display()),
    }
}

fn hopped(hop: &HopLabel, text: &str) -> String {
    format!("SSH {hop}: {text}")
}

fn plain(text: &str) -> String {
    format!("SSH: {text}")
}

/// The methods tried, in order, with the agent's keys counted as one entry
/// where they appear first.
fn tried_list(tried: &[Method]) -> String {
    let agent_keys = tried.iter().filter(|m| **m == Method::Agent).count();
    let mut parts: Vec<String> = Vec::new();
    let mut agent_listed = false;
    for method in tried {
        let part = match method {
            Method::Agent if agent_listed => continue,
            Method::Agent => {
                agent_listed = true;
                if agent_keys == 1 {
                    tr(Msg::SshMethodAgent).to_string()
                } else {
                    trf(Msg::SshMethodAgentKeys, &[("n", &agent_keys)])
                }
            }
            Method::Key(path) => path.display().to_string(),
            Method::Certificate(path) => {
                trf(Msg::SshMethodCertificate, &[("path", &path.display())])
            }
            Method::KeyboardInteractive => tr(Msg::SshMethodKbd).to_string(),
            Method::Password => tr(Msg::SshMethodPassword).to_string(),
        };
        parts.push(part);
    }
    parts.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{self, Locale};

    fn hop(host: &str, via: Option<&str>) -> HopLabel {
        HopLabel {
            user: "srvmgf".into(),
            host: host.into(),
            port: 22222,
            via: via.map(str::to_string),
        }
    }

    #[test]
    fn hop_label_display() {
        assert_eq!(
            hop("177.128.224.191", None).to_string(),
            "srvmgf@177.128.224.191:22222"
        );
        assert_eq!(hop("::1", None).to_string(), "srvmgf@[::1]:22222");
        assert_eq!(
            hop("db.internal", Some("bastion")).to_string(),
            "srvmgf@db.internal:22222 via bastion"
        );
    }

    #[test]
    fn localized_prefixes_the_hop() {
        i18n::init(Locale::PtBr);
        let h = hop("10.0.0.1", Some("a"));
        let e = SshError::Connect {
            hop: h.clone(),
            message: "refused".into(),
        };
        assert_eq!(
            e.localized(),
            format!(
                "SSH srvmgf@10.0.0.1:22222 via a: {}",
                trf(Msg::SshConnectFailed, &[("msg", &"refused")])
            )
        );
        let e = SshError::ServerGaveUp { hop: h.clone() };
        assert_eq!(
            e.localized(),
            format!(
                "SSH srvmgf@10.0.0.1:22222 via a: {}",
                tr(Msg::SshServerGaveUp)
            )
        );
        let e = SshError::Declined { hop: h };
        assert_eq!(
            e.localized(),
            format!("SSH srvmgf@10.0.0.1:22222 via a: {}", tr(Msg::SshDeclined))
        );
    }

    #[test]
    fn localized_without_a_hop() {
        i18n::init(Locale::PtBr);
        let e = SshError::Config {
            file: PathBuf::from("/h/.ssh/config"),
            line: Some(12),
            message: "x".into(),
        };
        assert_eq!(e.localized(), "SSH: /h/.ssh/config:12: x");
        let e = SshError::Config {
            file: PathBuf::from("/h/.ssh/config"),
            line: None,
            message: "x".into(),
        };
        assert_eq!(e.localized(), "SSH: /h/.ssh/config: x");
        let e = SshError::Lost {
            message: "eof".into(),
        };
        assert_eq!(e.localized(), trf(Msg::SshLost, &[("msg", &"eof")]));
    }

    #[test]
    fn auth_failed_lists_what_was_tried() {
        i18n::init(Locale::PtBr);
        let e = SshError::AuthFailed {
            hop: hop("h", None),
            tried: vec![
                Method::Agent,
                Method::Agent,
                Method::Key(PathBuf::from("/h/.ssh/id_ed25519")),
                Method::Password,
            ],
            too_many: false,
            non_interactive: false,
        };
        let tried = format!(
            "{}, /h/.ssh/id_ed25519, {}",
            trf(Msg::SshMethodAgentKeys, &[("n", &2)]),
            tr(Msg::SshMethodPassword)
        );
        assert_eq!(
            e.localized(),
            format!(
                "SSH srvmgf@h:22222: {}",
                trf(Msg::SshAuthFailed, &[("tried", &tried)])
            )
        );
        let e = SshError::AuthFailed {
            hop: hop("h", None),
            tried: vec![],
            too_many: false,
            non_interactive: false,
        };
        assert_eq!(
            e.localized(),
            format!("SSH srvmgf@h:22222: {}", tr(Msg::SshAuthNothingTried))
        );
        let e = SshError::AuthFailed {
            hop: hop("h", None),
            tried: vec![Method::Agent],
            too_many: true,
            non_interactive: false,
        };
        assert_eq!(
            e.localized(),
            format!(
                "SSH srvmgf@h:22222: {}; {}",
                trf(Msg::SshAuthFailed, &[("tried", &tr(Msg::SshMethodAgent))]),
                tr(Msg::SshAuthTooMany)
            )
        );
        let e = SshError::AuthFailed {
            hop: hop("h", None),
            tried: vec![],
            too_many: false,
            non_interactive: true,
        };
        assert_eq!(
            e.localized(),
            format!(
                "SSH srvmgf@h:22222: {}; {}",
                tr(Msg::SshAuthNothingTried),
                tr(Msg::SshAuthNonInteractive)
            )
        );
    }

    #[test]
    fn error_stays_small() {
        // `DbError` will carry an `SshError`; clippy's `result_large_err`
        // starts at 128 bytes.
        assert!(std::mem::size_of::<SshError>() <= 120);
    }

    #[test]
    fn host_key_changed_names_the_line_to_fix() {
        i18n::init(Locale::PtBr);
        let change = HostKeyChange {
            file: PathBuf::from("/h/.ssh/known_hosts"),
            line: 4,
            fingerprint: "SHA256:new".into(),
            known: vec!["SHA256:old".into()],
        };
        let e = SshError::HostKeyChanged {
            hop: hop("h", None),
            change: Box::new(change),
        };
        assert_eq!(
            e.localized(),
            format!(
                "SSH srvmgf@h:22222: {}",
                trf(
                    Msg::SshHostKeyChanged,
                    &[
                        ("fingerprint", &"SHA256:new"),
                        ("file", &"/h/.ssh/known_hosts"),
                        ("line", &4),
                        ("known", &"SHA256:old"),
                    ]
                )
            )
        );
    }

    #[test]
    fn proxy_command_shows_code_and_stderr() {
        i18n::init(Locale::PtBr);
        let e = SshError::ProxyCommand {
            hop: hop("h", None),
            status: Some(3),
            stderr: "nope\n".into(),
        };
        assert_eq!(
            e.localized(),
            format!(
                "SSH srvmgf@h:22222: {}\nnope",
                trf(Msg::SshProxyCommandExit, &[("code", &3)])
            )
        );
    }
}
