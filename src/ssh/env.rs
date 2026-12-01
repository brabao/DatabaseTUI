//! What SSH needs from the process environment, read once in `main`.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

/// The process environment as SSH sees it: home, local user, config files,
/// agent socket, runtime directory and environment variables.
/// [`SshEnv::from_process`] is the only code that reads them; the rest of
/// the library takes an `SshEnv`, so tests use [`SshEnv::isolated`] and
/// never touch the real `~/.ssh` or agent.
#[derive(Clone, PartialEq, Eq)]
pub struct SshEnv {
    /// The user's home directory (`~`, `%d`).
    pub home: PathBuf,
    /// The local user name (`%u`, the default remote user).
    pub local_user: String,
    /// The local host name, with its domain if it has one (`%l`).
    pub local_host: String,
    /// The user's `ssh_config` (`~/.ssh/config`).
    pub user_config: PathBuf,
    /// The system-wide `ssh_config` (`/etc/ssh/ssh_config`); its directory
    /// also holds the system `known_hosts` files and anchors its
    /// `Include`s.
    pub system_config: PathBuf,
    /// The agent socket (`SSH_AUTH_SOCK`), if set.
    pub agent_socket: Option<PathBuf>,
    /// The per-user runtime directory (`XDG_RUNTIME_DIR`), if set.
    pub runtime_dir: Option<PathBuf>,
    /// The temporary directory.
    pub temp_dir: PathBuf,
    /// The user id (`%i`, owner of the private socket directory);
    /// `u32::MAX` when it could not be found out.
    pub uid: u32,
    /// Environment variables, for `${VAR}` and `IdentityAgent $VAR` in
    /// `ssh_config`. Never printed by `Debug`.
    pub vars: BTreeMap<String, String>,
}

impl fmt::Debug for SshEnv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SshEnv")
            .field("home", &self.home)
            .field("local_user", &self.local_user)
            .field("local_host", &self.local_host)
            .field("user_config", &self.user_config)
            .field("system_config", &self.system_config)
            .field("agent_socket", &self.agent_socket)
            .field("runtime_dir", &self.runtime_dir)
            .field("temp_dir", &self.temp_dir)
            .field("uid", &self.uid)
            .field("vars", &format_args!("<{} variables>", self.vars.len()))
            .finish()
    }
}

impl SshEnv {
    /// Reads the environment of this process: `HOME`, `USER`/`LOGNAME`,
    /// `SSH_AUTH_SOCK`, `XDG_RUNTIME_DIR`, the host name and the user id.
    /// Call it once, in `main`.
    pub fn from_process() -> SshEnv {
        let vars: BTreeMap<String, String> = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .collect();
        let var = |name: &str| vars.get(name).filter(|v| !v.is_empty()).cloned();
        let home = var("HOME")
            .map(PathBuf::from)
            .or_else(|| directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("/"));
        let temp_dir = std::env::temp_dir();
        let uid = owner_of_new_file(&temp_dir)
            .or_else(|| owner_of(&home))
            .unwrap_or(u32::MAX);
        let local_user = var("USER")
            .or_else(|| var("LOGNAME"))
            .or_else(|| passwd_name(uid))
            .or_else(|| {
                home.file_name()
                    .and_then(|n| n.to_str())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| "user".to_string());
        let local_host = ["/proc/sys/kernel/hostname", "/etc/hostname"]
            .iter()
            .find_map(|p| {
                let name = std::fs::read_to_string(p).ok()?;
                let name = name.trim();
                (!name.is_empty()).then(|| name.to_string())
            })
            .or_else(|| var("HOSTNAME"))
            .unwrap_or_else(|| "localhost".to_string());
        SshEnv {
            user_config: home.join(".ssh").join("config"),
            system_config: PathBuf::from("/etc/ssh/ssh_config"),
            agent_socket: var("SSH_AUTH_SOCK").map(PathBuf::from),
            runtime_dir: var("XDG_RUNTIME_DIR")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute()),
            home,
            local_user,
            local_host,
            temp_dir,
            uid,
            vars,
        }
    }

    /// An environment inside `dir`, for tests: `dir` is the home (so the
    /// user config is `dir/.ssh/config`), the system config is
    /// `dir/etc/ssh/ssh_config`, there is no agent, the runtime directory
    /// is `dir/run` and the temporary directory `dir/tmp` (neither is
    /// created), the local user is `dbtui` and no variables are set. The
    /// user id is the owner of `dir`.
    pub fn isolated(dir: &Path) -> SshEnv {
        SshEnv {
            home: dir.to_path_buf(),
            local_user: "dbtui".to_string(),
            local_host: "localhost".to_string(),
            user_config: dir.join(".ssh").join("config"),
            system_config: dir.join("etc").join("ssh").join("ssh_config"),
            agent_socket: None,
            runtime_dir: Some(dir.join("run")),
            temp_dir: dir.join("tmp"),
            uid: owner_of(dir).unwrap_or(u32::MAX),
            vars: BTreeMap::new(),
        }
    }
}

/// The owner of `path`.
#[cfg(unix)]
fn owner_of(path: &Path) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|m| m.uid())
}

#[cfg(not(unix))]
fn owner_of(_path: &Path) -> Option<u32> {
    None
}

/// The user id of this process, without `libc`: the owner of a file it
/// creates in `dir` (removed again).
#[cfg(unix)]
fn owner_of_new_file(dir: &Path) -> Option<u32> {
    use std::os::unix::fs::MetadataExt;
    for n in 0..8 {
        let path = dir.join(format!(".databasetui-uid-{}-{n}", std::process::id()));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => {
                let uid = file.metadata().ok().map(|m| m.uid());
                drop(file);
                let _ = std::fs::remove_file(&path);
                return uid;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return None,
        }
    }
    None
}

#[cfg(not(unix))]
fn owner_of_new_file(_dir: &Path) -> Option<u32> {
    None
}

/// The name of user `uid` in `/etc/passwd`.
fn passwd_name(uid: u32) -> Option<String> {
    let passwd = std::fs::read_to_string("/etc/passwd").ok()?;
    passwd.lines().find_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next()?;
        let id: u32 = fields.nth(1)?.parse().ok()?;
        (id == uid && !name.is_empty()).then(|| name.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolated_stays_inside_dir() {
        let d = tempfile::tempdir().unwrap();
        let env = SshEnv::isolated(d.path());
        assert_eq!(env.home, d.path());
        assert!(env.user_config.starts_with(d.path()));
        assert!(env.system_config.starts_with(d.path()));
        assert_eq!(env.agent_socket, None);
        assert_eq!(env.runtime_dir, Some(d.path().join("run")));
        assert!(env.temp_dir.starts_with(d.path()));
        assert!(env.vars.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn uid_is_the_owner_of_what_the_process_creates() {
        let d = tempfile::tempdir().unwrap();
        let probe = owner_of_new_file(d.path()).unwrap();
        assert_eq!(SshEnv::isolated(d.path()).uid, probe);
        // The probe file is gone.
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn from_process_finds_the_uid() {
        let env = SshEnv::from_process();
        assert_eq!(Some(env.uid), owner_of_new_file(&env.temp_dir));
        assert!(!env.local_user.is_empty());
    }

    #[test]
    fn debug_hides_variable_values() {
        let d = tempfile::tempdir().unwrap();
        let mut env = SshEnv::isolated(d.path());
        env.vars.insert("PGPASSWORD".into(), "hunter2".into());
        let text = format!("{env:?}");
        assert!(!text.contains("hunter2"));
        assert!(text.contains("<1 variables>"));
    }
}
