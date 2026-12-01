//! The order of the authentication attempts (design §6.8): OpenSSH's
//! order, within the methods the server offers.

use std::path::PathBuf;

use russh::keys::PublicKey;

use crate::ssh::config::ResolvedHost;
use crate::ssh::keys::KeyFile;

/// One authentication attempt, in the order [`plan`] gives them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attempt {
    /// The agent's key (or certificate) at `index` of the agent's list.
    Agent {
        /// Position in the agent's identities.
        index: usize,
    },
    /// A private key file, with its certificate when there is one.
    File {
        /// The private key.
        path: PathBuf,
        /// The certificate for the key (`CertificateFile` or
        /// `<path>-cert.pub`).
        cert: Option<PathBuf>,
    },
    /// Keyboard-interactive.
    KeyboardInteractive,
    /// Password.
    Password,
}

impl Attempt {
    /// The SSH method the attempt uses (`publickey`,
    /// `keyboard-interactive` or `password`).
    pub fn method_name(&self) -> &'static str {
        match self {
            Attempt::Agent { .. } | Attempt::File { .. } => "publickey",
            Attempt::KeyboardInteractive => "keyboard-interactive",
            Attempt::Password => "password",
        }
    }
}

/// One identity the agent holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentKey {
    /// The public key (for a certificate, the key it certifies).
    pub public: PublicKey,
    /// Whether the identity is a certificate.
    pub cert: bool,
    /// The agent's comment for it.
    pub comment: String,
}

/// The attempts to make, in order (design §6.8). The methods follow
/// `PreferredAuthentications`, limited to those the server offers
/// (`server_methods`) and the config allows. Within `publickey`, the
/// agent's identities come first (with `IdentitiesOnly`, only those whose
/// key is one of `files`), then the files whose key the agent does not
/// hold (those sign through the agent instead).
pub fn plan(
    r: &ResolvedHost,
    agent: &[AgentKey],
    files: &[KeyFile],
    server_methods: &[String],
) -> Vec<Attempt> {
    let offered = |name: &str| server_methods.iter().any(|m| m == name);
    let same = |a: &PublicKey, b: &PublicKey| a.key_data() == b.key_data();
    let mut attempts = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    for method in &r.methods.preferred {
        if seen.contains(&method.as_str()) || !offered(method) {
            continue;
        }
        seen.push(method);
        match method.as_str() {
            "publickey" if r.methods.pubkey => {
                let is_file_key = |k: &PublicKey| {
                    files
                        .iter()
                        .any(|f| f.public.as_ref().is_some_and(|p| same(p, k)))
                };
                for (index, a) in agent.iter().enumerate() {
                    if !r.identities_only || is_file_key(&a.public) {
                        attempts.push(Attempt::Agent { index });
                    }
                }
                for f in files {
                    // A certificate in the agent does not cover the plain
                    // key: the file is still tried.
                    let in_agent = f
                        .public
                        .as_ref()
                        .is_some_and(|p| agent.iter().any(|a| !a.cert && same(&a.public, p)));
                    if !in_agent {
                        attempts.push(Attempt::File {
                            path: f.path.clone(),
                            cert: f.cert.clone(),
                        });
                    }
                }
            }
            "keyboard-interactive" if r.methods.kbd_interactive => {
                attempts.push(Attempt::KeyboardInteractive);
            }
            "password" if r.methods.password => attempts.push(Attempt::Password),
            _ => {}
        }
    }
    attempts
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ssh::config::{resolve, Overrides};
    use crate::ssh::SshEnv;
    use russh::keys::ssh_key::private::Ed25519Keypair;
    use russh::keys::PrivateKey;

    fn key(seed: u8) -> PublicKey {
        PrivateKey::from(Ed25519Keypair::from_seed(&[seed; 32]))
            .public_key()
            .clone()
    }

    fn host(config: &str) -> ResolvedHost {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join(".ssh")).unwrap();
        std::fs::write(d.path().join(".ssh/config"), config).unwrap();
        resolve("h", &Overrides::default(), &SshEnv::isolated(d.path())).unwrap()
    }

    fn methods(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    fn agent_k1_k2() -> Vec<AgentKey> {
        [1, 2]
            .map(|s| AgentKey {
                public: key(s),
                cert: false,
                comment: format!("k{s}"),
            })
            .to_vec()
    }

    fn files_k2_k3() -> Vec<KeyFile> {
        [2, 3]
            .map(|s| KeyFile {
                path: PathBuf::from(format!("/k/k{s}")),
                public: Some(key(s)),
                cert: None,
            })
            .to_vec()
    }

    const ALL: [&str; 3] = ["publickey", "keyboard-interactive", "password"];

    #[test]
    fn plan_order() {
        let file_k3 = Attempt::File {
            path: PathBuf::from("/k/k3"),
            cert: None,
        };
        let r = host("Host h\n");
        assert_eq!(
            plan(&r, &agent_k1_k2(), &files_k2_k3(), &methods(&["publickey"])),
            vec![
                Attempt::Agent { index: 0 },
                Attempt::Agent { index: 1 },
                file_k3.clone(),
            ]
        );

        let r = host("Host h\n  IdentitiesOnly yes\n");
        assert_eq!(
            plan(&r, &agent_k1_k2(), &files_k2_k3(), &methods(&["publickey"])),
            vec![Attempt::Agent { index: 1 }, file_k3.clone()]
        );

        let r = host("Host h\n  PubkeyAuthentication no\n");
        assert_eq!(
            plan(&r, &agent_k1_k2(), &files_k2_k3(), &methods(&ALL)),
            vec![Attempt::KeyboardInteractive, Attempt::Password]
        );
        // Only what the server offers.
        assert_eq!(
            plan(&r, &agent_k1_k2(), &files_k2_k3(), &methods(&["password"])),
            vec![Attempt::Password]
        );
    }

    #[test]
    fn plan_follows_preferred_and_disabled_methods() {
        let r = host("Host h\n  PreferredAuthentications password,publickey\n");
        assert_eq!(
            plan(&r, &agent_k1_k2()[..1], &[], &methods(&ALL)),
            vec![Attempt::Password, Attempt::Agent { index: 0 }]
        );
        let r = host("Host h\n  PasswordAuthentication no\n  KbdInteractiveAuthentication no\n");
        assert_eq!(plan(&r, &[], &[], &methods(&ALL)), vec![]);
    }

    #[test]
    fn plan_keeps_files_whose_key_only_the_agent_certifies() {
        let r = host("Host h\n");
        let agent = vec![AgentKey {
            public: key(2),
            cert: true,
            comment: String::new(),
        }];
        assert_eq!(
            plan(&r, &agent, &files_k2_k3(), &methods(&["publickey"])),
            vec![
                Attempt::Agent { index: 0 },
                Attempt::File {
                    path: PathBuf::from("/k/k2"),
                    cert: None
                },
                Attempt::File {
                    path: PathBuf::from("/k/k3"),
                    cert: None
                },
            ]
        );
    }
}
