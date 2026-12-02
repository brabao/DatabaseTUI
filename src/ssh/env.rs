//! What SSH needs from the process environment, read once in `main`.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The process environment as SSH sees it: home, local user, config files,
/// agent socket, runtime directory and environment variables.
/// [`SshEnv::from_process`] is the only code that reads them; the rest of
/// the library takes an `SshEnv`, so tests use [`SshEnv::isolated`] and
/// never touch the real `~/.ssh` or agent.
#[derive(Clone, PartialEq, Eq)]
pub struct SshEnv {
    /// The user's home directory (`~`, `%d`).
    pub home: PathBuf,
    /// The user name from `USER`/`LOGNAME`, when set; see
    /// [`SshEnv::local_user`] for the fallbacks.
    user_hint: Option<String>,
    /// The local user name, found on first use.
    local_user: OnceLock<String>,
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
    /// The user id, found on first use.
    uid: OnceLock<u32>,
    /// Environment variables, for `${VAR}` and `IdentityAgent $VAR` in
    /// `ssh_config`. Never printed by `Debug`.
    pub vars: BTreeMap<String, String>,
}

impl fmt::Debug for SshEnv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SshEnv")
            .field("home", &self.home)
            .field("local_user", &self.local_user())
            .field("local_host", &self.local_host)
            .field("user_config", &self.user_config)
            .field("system_config", &self.system_config)
            .field("agent_socket", &self.agent_socket)
            .field("runtime_dir", &self.runtime_dir)
            .field("temp_dir", &self.temp_dir)
            .field("uid", &self.uid.get())
            .field("vars", &format_args!("<{} variables>", self.vars.len()))
            .finish()
    }
}

impl SshEnv {
    /// Reads the environment of this process: `HOME`, `USER`/`LOGNAME`,
    /// `SSH_AUTH_SOCK`, `XDG_RUNTIME_DIR` and the host name. Call it once,
    /// in `main`. It creates no file: the user id and the user name
    /// fallbacks are found by [`SshEnv::uid`] and [`SshEnv::local_user`]
    /// on first use.
    pub fn from_process() -> SshEnv {
        let vars: BTreeMap<String, String> = std::env::vars_os()
            .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
            .collect();
        SshEnv::from_vars(vars, std::env::temp_dir())
    }

    /// [`SshEnv::from_process`] with the variables and the temporary
    /// directory given (tests).
    fn from_vars(vars: BTreeMap<String, String>, temp_dir: PathBuf) -> SshEnv {
        let var = |name: &str| vars.get(name).filter(|v| !v.is_empty()).cloned();
        let home = var("HOME")
            .map(PathBuf::from)
            .or_else(|| directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("/"));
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
            user_hint: var("USER").or_else(|| var("LOGNAME")),
            home,
            local_user: OnceLock::new(),
            local_host,
            temp_dir,
            uid: OnceLock::new(),
            vars,
        }
    }

    /// The user id (`%i`, owner of the private socket directory);
    /// `u32::MAX` when it could not be found out. Found on the first call:
    /// on Linux the owner of `/proc/self`, elsewhere the owner of a file
    /// the process creates in the temporary directory (removed again),
    /// else of the home directory.
    pub fn uid(&self) -> u32 {
        *self.uid.get_or_init(|| {
            process_uid()
                .or_else(|| owner_of_new_file(&self.temp_dir))
                .or_else(|| owner_of(&self.home))
                .unwrap_or(u32::MAX)
        })
    }

    /// The local user name (`%u`, the default remote user): `USER`,
    /// `LOGNAME`, the user's `/etc/passwd` entry, the home directory's
    /// name, else `user`. The last two are found on the first call.
    pub fn local_user(&self) -> &str {
        self.local_user.get_or_init(|| {
            self.user_hint
                .clone()
                .or_else(|| passwd_name(self.uid()))
                .or_else(|| {
                    self.home
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| "user".to_string())
        })
    }

    /// This environment with another user id (tests).
    #[cfg(test)]
    pub(crate) fn with_uid(mut self, uid: u32) -> SshEnv {
        self.uid = OnceLock::from(uid);
        self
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
            user_hint: None,
            local_user: OnceLock::from("dbtui".to_string()),
            local_host: "localhost".to_string(),
            user_config: dir.join(".ssh").join("config"),
            system_config: dir.join("etc").join("ssh").join("ssh_config"),
            agent_socket: None,
            runtime_dir: Some(dir.join("run")),
            temp_dir: dir.join("tmp"),
            uid: OnceLock::from(owner_of(dir).unwrap_or(u32::MAX)),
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

/// The user id of this process on Linux, without `libc`: the owner of
/// `/proc/self`.
#[cfg(target_os = "linux")]
fn process_uid() -> Option<u32> {
    owner_of(Path::new("/proc/self"))
}

#[cfg(not(target_os = "linux"))]
fn process_uid() -> Option<u32> {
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
        assert_eq!(SshEnv::isolated(d.path()).uid(), probe);
        // The probe file is gone.
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn from_process_finds_the_uid() {
        let env = SshEnv::from_process();
        assert_eq!(Some(env.uid()), owner_of_new_file(&env.temp_dir));
        assert!(!env.local_user().is_empty());
    }

    #[test]
    fn from_process_creates_no_file() {
        let d = tempfile::tempdir().unwrap();
        let env = SshEnv::from_vars(BTreeMap::new(), d.path().to_path_buf());
        let entries = || std::fs::read_dir(d.path()).unwrap().count();
        assert_eq!(entries(), 0);
        // Only the first use of the uid looks for it (on Linux without
        // creating anything either).
        assert!(env.uid.get().is_none());
        env.uid();
        assert!(env.uid.get().is_some());
        let _ = env.local_user();
        assert_eq!(entries(), 0);
    }

    #[test]
    fn local_user_prefers_the_variables() {
        let d = tempfile::tempdir().unwrap();
        let vars = BTreeMap::from([("USER".to_string(), "ana".to_string())]);
        let env = SshEnv::from_vars(vars, d.path().to_path_buf());
        assert_eq!(env.local_user(), "ana");
        // Not needed, so never looked up.
        assert!(env.uid.get().is_none());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn uid_matches_proc_self() {
        use std::os::unix::fs::MetadataExt;
        let uid = std::fs::metadata("/proc/self").unwrap().uid();
        assert_eq!(SshEnv::from_process().uid(), uid);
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
