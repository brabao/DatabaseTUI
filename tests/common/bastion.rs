//! A throwaway home for SSH tunnels through the compose bastion, shared by
//! the integration tests that connect through it.

use databasetui::db::ConnectContext;
use databasetui::ssh::{SshEnv, Tunnels};
use tempfile::TempDir;

/// The test-only key of user `dbtui` on the SSH servers.
pub const USER_KEY: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/ssh/id_ed25519");

/// A home for the tunnels (under `/tmp`, so socket paths stay short), with
/// an `ssh_config` whose `Host bastion` is the compose bastion.
pub struct BastionHome {
    dir: TempDir,
    tunnels: Tunnels,
}

impl BastionHome {
    /// A home whose `ssh_config` has `Host bastion`, then `extra`, then
    /// `Host *` with the test key (unless `with_key` is false) and a
    /// `known_hosts` of its own that takes new keys without asking.
    pub fn new(with_key: bool, extra: &str) -> BastionHome {
        let dir = tempfile::Builder::new()
            .prefix("dbtui-it")
            .tempdir_in("/tmp")
            .unwrap();
        for sub in [".ssh", "run"] {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(dir.path().join(sub))
                .unwrap();
        }
        let key = dir.path().join(".ssh/id_test");
        if with_key {
            // Git keeps no file modes: a private copy of the key.
            use std::os::unix::fs::PermissionsExt;
            std::fs::copy(USER_KEY, &key).unwrap();
            std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        let identity = if with_key {
            format!("  IdentityFile {}\n", key.display())
        } else {
            String::new()
        };
        let config = format!(
            "Host bastion\n  HostName 127.0.0.1\n  Port 2222\n  User dbtui\n\
             {extra}\
             Host *\n{identity}  UserKnownHostsFile {}\n  StrictHostKeyChecking accept-new\n",
            dir.path().join("known_hosts").display()
        );
        std::fs::write(dir.path().join(".ssh/config"), config).unwrap();
        let tunnels = Tunnels::new(SshEnv::isolated(dir.path()));
        BastionHome { dir, tunnels }
    }

    /// The tunnels of this home.
    pub fn tunnels(&self) -> &Tunnels {
        &self.tunnels
    }

    /// The known hosts recorded so far, one line each.
    pub fn known_hosts(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.path().join("known_hosts"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// A context with the database passwords and no SSH questions.
    pub fn ctx(&self) -> ConnectContext {
        ConnectContext::headless(super::net::secrets(), self.tunnels.clone())
    }
}
