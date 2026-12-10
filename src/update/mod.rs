//! Self-update (design `docs/superpowers/specs/2026-12-10-atualizacao-automatica-design.md`):
//! find the latest GitHub release, download the archive for this platform,
//! check it like `install.sh` does and put the new binary in place of the
//! running one, in the same folder.
//!
//! The TUI runs [`spawn_background`]; `databasetui update` runs [`command`].
//! The CLI and MCP modes never check.

mod archive;
pub mod command;
mod source;
mod state;

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use semver::Version;
use serde::Deserialize;

pub use source::Source;

/// The repository whose releases are installed.
pub const REPO_URL: &str = "https://github.com/brabao/DatabaseTUI";

/// The `updates` setting of `config.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Download and install new releases, then say so.
    #[default]
    Auto,
    /// Only say that a new release exists.
    Notify,
    /// Never check.
    Off,
}

/// An update that failed; the message is English, for the CLI and logs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateError(String);

impl UpdateError {
    fn new(msg: impl Into<String>) -> UpdateError {
        UpdateError(msg.into())
    }
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UpdateError {}

/// What the running binary is, as far as updating it goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Install {
    /// A development build (debug, or under a cargo `target/` folder):
    /// never checked.
    Dev,
    /// Installed by `cargo install`: cargo keeps track of it, so it is only
    /// told about.
    Cargo,
    /// A file that may be replaced (if its folder is writable).
    File(PathBuf),
}

/// Classifies the binary at `exe` (already resolved by `current_exe`).
/// `debug` is whether this is a debug build; `cargo_home` is `$CARGO_HOME`
/// and `home` the user's home folder, when known.
pub fn classify(
    exe: &Path,
    debug: bool,
    cargo_home: Option<&Path>,
    home: Option<&Path>,
) -> Install {
    let dir = exe.parent();
    let dir_name = dir.and_then(Path::file_name).and_then(|n| n.to_str());
    let under_target = exe
        .ancestors()
        .skip(2)
        .any(|a| a.file_name().is_some_and(|n| n == "target"));
    if debug || (matches!(dir_name, Some("debug" | "release")) && under_target) {
        return Install::Dev;
    }
    let cargo_bins = [
        cargo_home.map(|c| c.join("bin")),
        home.map(|h| h.join(".cargo").join("bin")),
    ];
    if cargo_bins
        .iter()
        .flatten()
        .any(|b| Some(b.as_path()) == dir)
    {
        return Install::Cargo;
    }
    Install::File(exe.to_path_buf())
}

/// The release target of this build, as the release archives name it;
/// `None` where no binary is published.
pub fn target() -> Option<&'static str> {
    if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("x86_64-unknown-linux-musl")
    } else if cfg!(all(
        any(target_os = "linux", target_os = "android"),
        target_arch = "aarch64"
    )) {
        Some("aarch64-unknown-linux-musl")
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("aarch64-apple-darwin")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("x86_64-apple-darwin")
    } else {
        None
    }
}

/// This build's version.
pub fn current_version() -> Version {
    Version::parse(env!("CARGO_PKG_VERSION")).expect("Cargo.toml holds a valid version")
}

/// Why a newer release was only told about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    /// Installing was not asked (`updates = "notify"`, `update --check`).
    NotAsked,
    /// The binary was installed by `cargo install`.
    Cargo,
    /// The binary's folder is not writable.
    ReadOnly(PathBuf),
}

/// What a check found or did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// No release is newer than this one (the latest release's version).
    UpToDate(Version),
    /// `version` is now at `path`; it runs from the next start.
    Installed {
        /// The installed release.
        version: Version,
        /// Where (the running binary's path).
        path: PathBuf,
    },
    /// `version` is newer and was not installed.
    Available {
        /// The newer release.
        version: Version,
        /// Why it was not installed.
        reason: Reason,
    },
}

/// One check, and the install when asked.
pub struct Request<'a> {
    /// Where releases come from.
    pub source: &'a Source,
    /// The running binary.
    pub install: &'a Install,
    /// The running binary's version.
    pub current: &'a Version,
    /// The release target ([`target`]).
    pub target: &'a str,
    /// Whether to install a newer release (or only report it).
    pub apply: bool,
    /// Progress lines for a person (the `update` command); `None` stays
    /// silent.
    pub log: Option<&'a (dyn Fn(&str) + Send + Sync)>,
}

impl Request<'_> {
    fn say(&self, msg: &str) {
        if let Some(log) = self.log {
            log(msg);
        }
    }
}

/// Checks for a newer release and, when `req.apply` and the binary can be
/// replaced, installs it in place of the running binary.
pub async fn run(req: &Request<'_>) -> Result<Outcome, UpdateError> {
    let latest = req.source.latest().await?;
    if latest <= *req.current {
        return Ok(Outcome::UpToDate(latest));
    }
    let available = |reason| Outcome::Available {
        version: latest.clone(),
        reason,
    };
    let exe = match req.install {
        Install::Dev => return Err(UpdateError::new("this is a development build")),
        Install::Cargo => return Ok(available(Reason::Cargo)),
        Install::File(_) if !req.apply => return Ok(available(Reason::NotAsked)),
        Install::File(exe) => exe,
    };
    // Another instance may have installed it already.
    if binary_version(exe).await.as_ref() == Some(&latest) {
        return Ok(Outcome::Installed {
            version: latest,
            path: exe.clone(),
        });
    }
    let dir = exe
        .parent()
        .ok_or_else(|| UpdateError::new(format!("{} has no folder", exe.display())))?;
    // Before downloading: a folder that cannot be written needs none.
    let mut staged = match Staged::create(dir) {
        Ok(s) => s,
        Err(e) if is_permission(&e) => return Ok(available(Reason::ReadOnly(dir.to_path_buf()))),
        Err(e) => {
            return Err(UpdateError::new(format!(
                "cannot write to {}: {e}",
                dir.display()
            )))
        }
    };
    let name = format!("databasetui-{}.tar.gz", req.target);
    req.say(&format!("downloading {name} (v{latest})"));
    let archive = req.source.download(&latest, &name).await?;
    let sums = req.source.download(&latest, "SHA256SUMS").await?;
    let sums = String::from_utf8_lossy(&sums);
    let expected = archive::expected_sha256(&sums, &name)
        .ok_or_else(|| UpdateError::new(format!("SHA256SUMS has no valid line for {name}")))?;
    let actual = archive::sha256_hex(&archive);
    if actual != expected {
        return Err(UpdateError::new(format!(
            "checksum mismatch for {name} (expected {expected}, got {actual})"
        )));
    }
    req.say("checksum OK");
    let binary = archive::extract_binary(&archive, &format!("databasetui-{}", req.target))?;
    staged.write(&binary)?;
    // It must run here and be the release it claims to be.
    match binary_version(&staged.path).await {
        Some(v) if v == latest => {}
        Some(v) => {
            return Err(UpdateError::new(format!(
                "the downloaded binary reports version {v}, not {latest}"
            )))
        }
        None => {
            return Err(UpdateError::new(
                "the downloaded binary does not run on this machine",
            ))
        }
    }
    staged.replace(exe)?;
    Ok(Outcome::Installed {
        version: latest,
        path: exe.clone(),
    })
}

/// Whether `e` means the folder may not be written.
fn is_permission(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::PermissionDenied
        || e.kind() == std::io::ErrorKind::ReadOnlyFilesystem
}

/// How long `--version` of a binary may take.
const VERSION_TIMEOUT: Duration = Duration::from_secs(10);

/// The version `path --version` prints (`databasetui X.Y.Z`), or `None`
/// when it does not run, takes too long or prints something else.
async fn binary_version(path: &Path) -> Option<Version> {
    let mut attempts = 0;
    let out = loop {
        let mut cmd = tokio::process::Command::new(path);
        cmd.arg("--version")
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        match tokio::time::timeout(VERSION_TIMEOUT, cmd.output())
            .await
            .ok()?
        {
            Ok(out) => break out,
            // "Text file busy": a process forked elsewhere in this program
            // may hold the just-written file open for a moment.
            Err(e) if e.raw_os_error() == Some(ETXTBSY) && attempts < 5 => {
                attempts += 1;
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(_) => return None,
        }
    };
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    Version::parse(text.trim().strip_prefix("databasetui ")?).ok()
}

/// `ETXTBSY` (the same number on Linux and macOS).
const ETXTBSY: i32 = 26;

/// The new binary, written next to the one it replaces under an
/// unpredictable hidden name; removed on drop unless it took the binary's
/// place.
struct Staged {
    path: PathBuf,
}

impl Staged {
    fn create(dir: &Path) -> std::io::Result<Staged> {
        let mut bytes = [0u8; 8];
        ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut bytes)
            .map_err(|_| std::io::Error::other("no random numbers"))?;
        let suffix: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let path = dir.join(format!(".databasetui.{suffix}"));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o700);
        opts.open(&path)?;
        Ok(Staged { path })
    }

    fn write(&mut self, data: &[u8]) -> Result<(), UpdateError> {
        let failed = |e: std::io::Error| {
            UpdateError::new(format!("cannot write {}: {e}", self.path.display()))
        };
        // Closed before it runs (a file open for writing cannot be run).
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&self.path)
                .map_err(failed)?;
            f.write_all(data).map_err(failed)?;
            f.sync_all().map_err(failed)?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o755))
                .map_err(failed)?;
        }
        Ok(())
    }

    /// Renames the staged file over `exe`: the folder never holds a
    /// half-written binary, and the running process keeps its old file.
    fn replace(self, exe: &Path) -> Result<(), UpdateError> {
        std::fs::rename(&self.path, exe)
            .map_err(|e| UpdateError::new(format!("cannot replace {}: {e}", exe.display())))?;
        std::mem::forget(self);
        Ok(())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// How the running binary is classified, from the process's own path and
/// environment.
pub fn this_install() -> Option<Install> {
    let exe = std::env::current_exe().ok()?;
    let exe = std::fs::canonicalize(&exe).unwrap_or(exe);
    let cargo_home = std::env::var_os("CARGO_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let home = directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf());
    Some(classify(
        &exe,
        cfg!(debug_assertions),
        cargo_home.as_deref(),
        home.as_deref(),
    ))
}

/// The first background check waits this long after the start.
const FIRST_DELAY: Duration = Duration::from_secs(5);
/// No two checks (of any instance) closer than this.
const MIN_GAP: Duration = Duration::from_secs(60 * 60);
/// Between the checks of a running TUI.
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);

/// Starts the TUI's background checks unless `mode` is [`Mode::Off`], the
/// binary is a development build or no release binary exists for this
/// platform. `notify` receives each outcome worth telling (an install, or a
/// newer release not installed; each version once). Errors stay silent:
/// the next check tries again. `data_dir` keeps the time of the last check.
pub fn spawn_background(
    rt: &tokio::runtime::Handle,
    mode: Mode,
    data_dir: PathBuf,
    notify: impl Fn(Outcome) + Send + 'static,
) -> Option<tokio::task::JoinHandle<()>> {
    if mode == Mode::Off {
        return None;
    }
    let install = this_install()?;
    if install == Install::Dev {
        return None;
    }
    let target = target()?;
    let state = data_dir.join(state::FILE);
    Some(rt.spawn(async move {
        let current = current_version();
        let Ok(source) = Source::github() else {
            return;
        };
        let mut told: Option<Version> = None;
        let mut delay = state::first_delay(&state, FIRST_DELAY, MIN_GAP);
        loop {
            tokio::time::sleep(delay).await;
            delay = EVERY;
            state::record_check(&state);
            let req = Request {
                source: &source,
                install: &install,
                current: &current,
                target,
                apply: mode == Mode::Auto,
                log: None,
            };
            match run(&req).await {
                Ok(Outcome::UpToDate(_)) | Err(_) => {}
                Ok(outcome @ Outcome::Installed { .. }) => {
                    notify(outcome);
                    // Nothing more to do until the restart.
                    return;
                }
                Ok(outcome @ Outcome::Available { .. }) => {
                    let Outcome::Available { version, .. } = &outcome else {
                        unreachable!()
                    };
                    if told.as_ref() != Some(version) {
                        told = Some(version.clone());
                        notify(outcome);
                    }
                }
            }
        }
    }))
}

#[cfg(test)]
mod tests;
