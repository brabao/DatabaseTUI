//! The private local end of a tunnel (design §6.2): a Unix socket in a
//! directory only the user can open.
//!
//! - The root is `$XDG_RUNTIME_DIR/databasetui/` when the runtime
//!   directory exists, else `<temp_dir>/databasetui-<uid>/`; when either
//!   would make a socket path of 100 bytes or more (macOS limit; a long
//!   `TMPDIR`), `/tmp/databasetui-<uid>/`. It is made `0700`; one that
//!   already exists must be a directory of the user with mode `0700`, or
//!   it is an error (never used silently).
//! - Each tunnel lives in `t<pid>-<n>/` (`0700`) under the root, its
//!   socket named `.s.PGSQL.<db_port>` (`0600`), as PostgreSQL wants it;
//!   the directory is removed when the tunnel closes. Directories of
//!   processes that no longer run are removed by [`remove_leftovers`].

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use crate::i18n::{tr, trf, Msg};
use crate::ssh::{SshEnv, SshError};

/// A Unix socket path must stay under this many bytes (`sun_path` is 104
/// bytes on macOS, 108 on Linux; the design keeps 100 for both).
pub(super) const MAX_SOCKET_PATH: usize = 100;

/// What a tunnel adds to the root, at its longest that matters:
/// `/t<pid>-<n>/.s.PGSQL.<port>` with a 10-digit pid and a 6-digit `n`.
const TUNNEL_PART: usize = "/t4294967295-999999/.s.PGSQL.65535".len();

/// Numbers the tunnel directories of this process (every [`super::Tunnels`]
/// shares the root).
static NEXT_TUNNEL: AtomicU64 = AtomicU64::new(1);

/// The directory the tunnels' sockets live in, made `0700` when missing.
/// Errors ([`SshError::LocalSocket`]) when it exists but is not a
/// directory of the user with mode `0700`.
pub fn socket_root(env: &SshEnv) -> Result<PathBuf, SshError> {
    socket_root_in(env, Path::new("/tmp"))
}

/// [`socket_root`], with `fallback` standing for `/tmp` (tests).
pub(super) fn socket_root_in(env: &SshEnv, fallback: &Path) -> Result<PathBuf, SshError> {
    let root = root_path_in(env, fallback);
    private_dir(&root, env.uid())?;
    Ok(root)
}

/// Where [`socket_root_in`] puts the directory, without touching it.
fn root_path_in(env: &SshEnv, fallback: &Path) -> PathBuf {
    let name = format!("databasetui-{}", env.uid());
    let preferred = match &env.runtime_dir {
        Some(run) if run.is_dir() => run.join("databasetui"),
        _ => env.temp_dir.join(&name),
    };
    if fits(&preferred) {
        preferred
    } else {
        fallback.join(&name)
    }
}

/// [`remove_leftovers`] in the socket directory of `env`, when it already
/// exists and is ours; never creates it.
pub(super) fn remove_leftovers_of(env: &SshEnv) {
    remove_leftovers_in(env, Path::new("/tmp"));
}

/// [`remove_leftovers_of`], with `fallback` standing for `/tmp`.
pub(super) fn remove_leftovers_in(env: &SshEnv, fallback: &Path) {
    let root = root_path_in(env, fallback);
    if root.symlink_metadata().is_ok() {
        // Checks it is a private directory of ours first.
        if let Ok(root) = socket_root_in(env, fallback) {
            remove_leftovers(&root);
        }
    }
}

/// Whether every socket under `root` stays under [`MAX_SOCKET_PATH`].
fn fits(root: &Path) -> bool {
    root.as_os_str().len() + TUNNEL_PART < MAX_SOCKET_PATH
}

fn local(path: &Path, message: String) -> SshError {
    SshError::LocalSocket {
        path: path.to_path_buf(),
        message,
    }
}

/// Makes `path` (`0700`) unless it exists, then checks it is a directory
/// of user `uid` that nobody else can open.
#[cfg(unix)]
fn private_dir(path: &Path, uid: u32) -> Result<(), SshError> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    if let Err(e) = std::fs::DirBuilder::new().mode(0o700).create(path) {
        if e.kind() != std::io::ErrorKind::AlreadyExists {
            return Err(local(path, e.to_string()));
        }
    }
    // Not followed: a symbolic link is not a directory of ours.
    let meta = std::fs::symlink_metadata(path).map_err(|e| local(path, e.to_string()))?;
    if !meta.is_dir() {
        return Err(local(path, tr(Msg::SshSocketNotDir).to_string()));
    }
    if meta.uid() != uid {
        return Err(local(
            path,
            trf(Msg::SshSocketOwner, &[("uid", &meta.uid())]),
        ));
    }
    let mode = meta.mode() & 0o7777;
    if mode != 0o700 {
        return Err(local(
            path,
            trf(Msg::SshSocketMode, &[("mode", &format!("{mode:04o}"))]),
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
fn private_dir(_path: &Path, _uid: u32) -> Result<(), SshError> {
    Err(SshError::Unsupported("SSH tunnels need Unix sockets"))
}

/// How long a MongoDB CA bundle may go unused before [`remove_ca_leftovers`] removes it.
const CA_BUNDLE_MAX_AGE: Duration = Duration::from_secs(24 * 3600);

/// Removes the MongoDB CA bundle files under `root` that nothing needs any more, without
/// following links: regular files `mongo-ca-<16 hex>.pem.<pid>-<n>.tmp` of processes that no
/// longer run (never this one's), and `mongo-ca-<16 hex>.pem` not modified for more than
/// [`CA_BUNDLE_MAX_AGE`]. The names are those `db::mongo::connect::ca_bundle` writes, which
/// renews the time of a bundle it reuses. Errors are ignored: a leftover only takes room.
///
/// A race is accepted: another instance that has been idle for 24 hours may have its bundle
/// removed just as it connects; the driver reads the file only when it builds the client,
/// so the cost is one failed connect that the next attempt fixes.
pub(crate) fn remove_ca_leftovers(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let me = std::process::id();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(meta) = entry.path().symlink_metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let stale = match ca_bundle_name(&name) {
            Some(None) => meta
                .modified()
                .ok()
                .and_then(|m| SystemTime::now().duration_since(m).ok())
                .is_some_and(|age| age > CA_BUNDLE_MAX_AGE),
            Some(Some(pid)) => pid != me && !alive(pid),
            None => false,
        };
        if stale {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// What a file name is among the CA bundle files: `Some(None)` for
/// `mongo-ca-<16 hex>.pem`, `Some(Some(pid))` for its temporary
/// `mongo-ca-<16 hex>.pem.<pid>-<n>.tmp`, `None` for anything else.
fn ca_bundle_name(name: &str) -> Option<Option<u32>> {
    let rest = name.strip_prefix("mongo-ca-")?;
    let (hex, rest) = rest.split_at_checked(16)?;
    if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let rest = rest.strip_prefix(".pem")?;
    if rest.is_empty() {
        return Some(None);
    }
    let (pid, n) = rest
        .strip_prefix('.')?
        .strip_suffix(".tmp")?
        .split_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(pid) || !digits(n) {
        return None;
    }
    Some(Some(pid.parse().ok()?))
}

/// Removes the tunnel directories (`t<pid>-<n>`) under `root` whose
/// process no longer runs, and the stale CA bundle files
/// ([`remove_ca_leftovers`]). Errors are ignored: a leftover only takes
/// room.
pub(super) fn remove_leftovers(root: &Path) {
    remove_ca_leftovers(root);
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let me = std::process::id();
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(tunnel_pid) else {
            continue;
        };
        let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
        if is_dir && pid != me && !alive(pid) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// The pid in a tunnel directory's name `t<pid>-<n>`.
fn tunnel_pid(name: &str) -> Option<u32> {
    let (pid, n) = name.strip_prefix('t')?.split_once('-')?;
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(pid) || !digits(n) {
        return None;
    }
    pid.parse().ok()
}

/// Whether process `pid` runs: `/proc/<pid>` where `/proc` exists (Linux),
/// else `kill -0` (macOS). When that cannot be told, it is taken as
/// running (nothing is removed).
///
/// Caveat: pids are those of this process's PID namespace. A process of
/// the same user in another namespace (a container) that shares the socket
/// root looks dead from here, and its tunnel directory would be removed;
/// a pid reused by an unrelated process keeps a leftover (harmless).
fn alive(pid: u32) -> bool {
    let proc = Path::new("/proc");
    if proc.join("self").exists() {
        return proc.join(pid.to_string()).exists();
    }
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_or(true, |s| s.success())
}

/// The listening socket of a tunnel.
#[cfg(unix)]
pub(super) type Listener = tokio::net::UnixListener;

/// One connection to a tunnel's socket.
#[cfg(unix)]
pub(super) type Stream = tokio::net::UnixStream;

/// A tunnel's own directory, `t<pid>-<n>`, removed (with its socket) on
/// drop.
pub(super) struct TunnelDir {
    path: PathBuf,
}

impl TunnelDir {
    /// Makes a new tunnel directory (`0700`) under `root`.
    /// A name already taken (left by an earlier process with the same
    /// pid) is skipped.
    pub(super) fn create(root: &Path) -> Result<TunnelDir, SshError> {
        let mut tries = 0;
        loop {
            let n = NEXT_TUNNEL.fetch_add(1, Ordering::Relaxed);
            let path = root.join(format!("t{}-{n}", std::process::id()));
            match make_dir(&path) {
                Ok(()) => return Ok(TunnelDir { path }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 100 => {
                    tries += 1;
                }
                Err(e) => return Err(local(&path, e.to_string())),
            }
        }
    }

    /// The directory.
    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    /// Listens on `.s.PGSQL.<db_port>` in the directory (`0600`). Call it
    /// within the tokio runtime.
    #[cfg(unix)]
    pub(super) fn listen(&self, db_port: u16) -> Result<(PathBuf, Listener), SshError> {
        use std::os::unix::fs::PermissionsExt;
        let endpoint = self.path.join(format!(".s.PGSQL.{db_port}"));
        let len = endpoint.as_os_str().len();
        if len >= MAX_SOCKET_PATH {
            return Err(local(
                &endpoint,
                trf(
                    Msg::SshSocketTooLong,
                    &[("len", &len), ("max", &MAX_SOCKET_PATH)],
                ),
            ));
        }
        let fail = |e: std::io::Error| local(&endpoint, e.to_string());
        let listener = std::os::unix::net::UnixListener::bind(&endpoint).map_err(fail)?;
        std::fs::set_permissions(&endpoint, std::fs::Permissions::from_mode(0o600))
            .map_err(fail)?;
        listener.set_nonblocking(true).map_err(fail)?;
        let listener = Listener::from_std(listener).map_err(fail)?;
        Ok((endpoint, listener))
    }

    #[cfg(not(unix))]
    pub(super) fn listen(&self, _db_port: u16) -> Result<(PathBuf, Listener), SshError> {
        Err(SshError::Unsupported("SSH tunnels need Unix sockets"))
    }
}

impl Drop for TunnelDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[cfg(unix)]
fn make_dir(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(path)
}

#[cfg(not(unix))]
fn make_dir(_path: &Path) -> std::io::Result<()> {
    Err(std::io::Error::from(std::io::ErrorKind::Unsupported))
}

/// Stand-ins where there are no Unix sockets: [`TunnelDir::listen`]
/// always fails there, so these are never used.
#[cfg(not(unix))]
mod stub {
    /// Never made.
    pub(crate) struct Listener;

    impl Listener {
        pub(crate) async fn accept(&self) -> std::io::Result<(Stream, ())> {
            std::future::pending().await
        }
    }

    /// Never made.
    pub(crate) type Stream = tokio::io::DuplexStream;
}

#[cfg(not(unix))]
pub(super) use stub::{Listener, Stream};

#[cfg(all(test, unix))]
pub(super) mod tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    #[test]
    fn stale_ca_bundles_and_their_temporaries_are_removed() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let hex = "0123456789abcdef";
        let old = root.join(format!("mongo-ca-{hex}.pem"));
        let fresh = root.join("mongo-ca-fedcba9876543210.pem");
        let dead_tmp = root.join(format!("mongo-ca-{hex}.pem.{}-3.tmp", dead_pid()));
        let my_tmp = root.join(format!("mongo-ca-{hex}.pem.{}-4.tmp", std::process::id()));
        let other = root.join("notes.pem");
        let short = root.join("mongo-ca-0123.pem");
        for f in [&old, &fresh, &dead_tmp, &my_tmp, &other, &short] {
            std::fs::write(f, "x").unwrap();
        }
        let day_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(25 * 3600);
        for f in [&old, &other, &short] {
            std::fs::File::options()
                .write(true)
                .open(f)
                .unwrap()
                .set_modified(day_ago)
                .unwrap();
        }
        remove_ca_leftovers(root);
        assert!(!old.exists() && !dead_tmp.exists());
        assert!(fresh.exists() && my_tmp.exists() && other.exists() && short.exists());
        // The tunnel cleanup does it too.
        std::fs::write(&old, "x").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(day_ago)
            .unwrap();
        remove_leftovers(root);
        assert!(!old.exists());
    }

    /// A pid no process has: above `pid_max` where it can be read, else
    /// one of a child that was spawned and reaped.
    pub(crate) fn dead_pid() -> u32 {
        if let Some(max) = std::fs::read_to_string("/proc/sys/kernel/pid_max")
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
        {
            return max + 1;
        }
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        pid
    }

    /// A temporary directory under `/tmp`, so the paths stay short on
    /// macOS too (its `TMPDIR` alone takes about 50 bytes).
    pub(crate) fn short_tempdir() -> tempfile::TempDir {
        tempfile::Builder::new().tempdir_in("/tmp").unwrap()
    }

    fn mode(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn socket_root_rules() {
        // No runtime directory: `<temp_dir>/databasetui-<uid>`, made 0700.
        let d = short_tempdir();
        let env = SshEnv::isolated(d.path());
        std::fs::create_dir(&env.temp_dir).unwrap();
        let fallback = d.path().join("fallback");
        std::fs::create_dir(&fallback).unwrap();
        let root = socket_root_in(&env, &fallback).unwrap();
        assert_eq!(
            root,
            env.temp_dir.join(format!("databasetui-{}", env.uid()))
        );
        assert_eq!(mode(&root), 0o700);
        // Again: the directory is reused.
        assert_eq!(socket_root_in(&env, &fallback).unwrap(), root);

        // With the runtime directory: `$XDG_RUNTIME_DIR/databasetui`.
        let run = env.runtime_dir.clone().unwrap();
        std::fs::DirBuilder::new().mode(0o700).create(&run).unwrap();
        let root = socket_root_in(&env, &fallback).unwrap();
        assert_eq!(root, run.join("databasetui"));
        assert_eq!(mode(&root), 0o700);

        // An existing directory open to others is an error, never used.
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        match socket_root_in(&env, &fallback) {
            Err(SshError::LocalSocket { path, .. }) => assert_eq!(path, root),
            other => panic!("{other:?}"),
        }
        assert_eq!(mode(&root), 0o755, "left as it was");

        // A directory of another user is an error.
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let other = env.clone().with_uid(env.uid().wrapping_add(1));
        assert!(matches!(
            socket_root_in(&other, &fallback),
            Err(SshError::LocalSocket { .. })
        ));

        // A symbolic link is not a directory of ours.
        let d2 = short_tempdir();
        let env2 = SshEnv::isolated(d2.path());
        std::fs::DirBuilder::new()
            .mode(0o700)
            .create(env2.runtime_dir.as_ref().unwrap())
            .unwrap();
        std::os::unix::fs::symlink(
            &root,
            env2.runtime_dir.as_ref().unwrap().join("databasetui"),
        )
        .unwrap();
        assert!(matches!(
            socket_root_in(&env2, &fallback),
            Err(SshError::LocalSocket { .. })
        ));

        // A temp_dir of 120 bytes: the fallback (`/tmp`) instead.
        let d3 = short_tempdir();
        let mut env3 = SshEnv::isolated(d3.path());
        let long = "x".repeat(120 - d3.path().as_os_str().len() - 1);
        env3.temp_dir = d3.path().join(long);
        assert_eq!(env3.temp_dir.as_os_str().len(), 120);
        std::fs::create_dir(&env3.temp_dir).unwrap();
        let root = socket_root_in(&env3, &fallback).unwrap();
        assert_eq!(root, fallback.join(format!("databasetui-{}", env3.uid())));
        assert_eq!(mode(&root), 0o700);
    }

    #[test]
    fn leftovers_of_dead_processes_are_removed() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let dead = root.join(format!("t{}-1", dead_pid()));
        std::fs::create_dir(&dead).unwrap();
        std::fs::write(dead.join(".s.PGSQL.5432"), "").unwrap();
        let mine = root.join(format!("t{}-7", std::process::id()));
        std::fs::create_dir(&mine).unwrap();
        let other = root.join("notes");
        std::fs::create_dir(&other).unwrap();
        let file = root.join(format!("t{}-2", dead_pid()));
        std::fs::write(&file, "").unwrap();
        remove_leftovers(root);
        assert!(!dead.exists());
        assert!(mine.exists());
        assert!(other.exists());
        assert!(file.exists(), "only directories");
    }

    #[test]
    fn tunnel_dir_is_private_and_removed_on_drop() {
        let d = tempfile::tempdir().unwrap();
        let dir = TunnelDir::create(d.path()).unwrap();
        let path = dir.path().to_path_buf();
        assert!(path
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with(&format!("t{}-", std::process::id())));
        assert_eq!(mode(&path), 0o700);
        drop(dir);
        assert!(!path.exists());
    }

    #[test]
    fn tunnel_dir_skips_names_already_taken() {
        let d = tempfile::tempdir().unwrap();
        let next = NEXT_TUNNEL.load(Ordering::Relaxed);
        let taken: Vec<PathBuf> = (next..next + 3)
            .map(|n| d.path().join(format!("t{}-{n}", std::process::id())))
            .collect();
        for t in &taken {
            std::fs::create_dir(t).unwrap();
        }
        let dir = TunnelDir::create(d.path()).unwrap();
        assert!(!taken.contains(&dir.path().to_path_buf()));
        assert!(dir.path().is_dir());
    }

    #[test]
    fn names_of_tunnel_dirs() {
        assert_eq!(tunnel_pid("t123-4"), Some(123));
        assert_eq!(tunnel_pid("t-4"), None);
        assert_eq!(tunnel_pid("t12x-4"), None);
        assert_eq!(tunnel_pid("t12-"), None);
        assert_eq!(tunnel_pid("x12-4"), None);
    }
}
