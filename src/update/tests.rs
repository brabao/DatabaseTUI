//! The whole update against a local HTTP server standing in for GitHub,
//! with shell scripts standing in for the binaries.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use super::archive::sha256_hex;
use super::archive::tests::release_archive;
use super::*;

const TARGET: &str = "test-target";
const ARCHIVE: &str = "databasetui-test-target.tar.gz";

/// One answer: status, extra headers, body.
type Answer = (u16, Vec<(&'static str, String)>, Vec<u8>);

/// A server answering each path from `routes` (404 otherwise); records
/// the paths asked.
struct Server {
    base: String,
    asked: Arc<Mutex<Vec<String>>>,
}

async fn serve(routes: HashMap<String, Answer>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/o/r", listener.local_addr().unwrap());
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    let routes = Arc::new(routes);
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let routes = routes.clone();
            let log = log.clone();
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 1024];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match sock.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let head = String::from_utf8_lossy(&buf);
                let path = head.split_whitespace().nth(1).unwrap_or("").to_owned();
                log.lock().unwrap().push(path.clone());
                let (status, headers, body) =
                    routes
                        .get(&path)
                        .cloned()
                        .unwrap_or((404, Vec::new(), b"not found".to_vec()));
                let mut resp = format!(
                    "HTTP/1.1 {status} X\r\ncontent-length: {}\r\nconnection: close\r\n",
                    body.len()
                );
                for (k, v) in headers {
                    resp.push_str(&format!("{k}: {v}\r\n"));
                }
                resp.push_str("\r\n");
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.write_all(&body).await;
                let _ = sock.shutdown().await;
            });
        }
    });
    Server { base, asked }
}

/// A script that prints `databasetui <version>` for `--version`.
fn script(version: &str) -> Vec<u8> {
    format!("#!/bin/sh\necho \"databasetui {version}\"\n").into_bytes()
}

/// `dir/databasetui`, an executable script of `version`.
fn installed(dir: &Path, version: &str) -> PathBuf {
    let exe = dir.join("databasetui");
    std::fs::write(&exe, script(version)).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    exe
}

/// Routes for release `tag` with `archive` and its `SHA256SUMS` (the
/// downloads go through a redirect, as GitHub's do).
fn release(tag: &str, archive: Vec<u8>, sums: String) -> HashMap<String, Answer> {
    let mut r = HashMap::new();
    r.insert(
        "/o/r/releases/latest".to_owned(),
        (
            302,
            vec![("location", format!("/o/r/releases/tag/{tag}"))],
            Vec::new(),
        ),
    );
    r.insert(
        format!("/o/r/releases/download/{tag}/{ARCHIVE}"),
        (
            302,
            vec![("location", format!("/storage/{ARCHIVE}"))],
            Vec::new(),
        ),
    );
    r.insert(format!("/storage/{ARCHIVE}"), (200, Vec::new(), archive));
    r.insert(
        format!("/o/r/releases/download/{tag}/SHA256SUMS"),
        (200, Vec::new(), sums.into_bytes()),
    );
    r
}

/// A good release `tag` whose binary reports `reports`.
fn good_release(tag: &str, reports: &str) -> HashMap<String, Answer> {
    let archive = release_archive(TARGET, &script(reports));
    let sums = format!("{}  {ARCHIVE}\n", sha256_hex(&archive));
    release(tag, archive, sums)
}

async fn check(server: &Server, exe: &Path, apply: bool) -> Result<Outcome, UpdateError> {
    let source = Source::new(&server.base, false).unwrap();
    let install = Install::File(exe.to_path_buf());
    let current = Version::new(0, 8, 0);
    let req = Request {
        source: &source,
        install: &install,
        current: &current,
        target: TARGET,
        apply,
        log: None,
    };
    run(&req).await
}

/// The file names in `dir` besides `databasetui` (leftovers).
fn leftovers(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n != "databasetui")
        .collect()
}

#[tokio::test]
async fn installs_a_newer_release_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let exe = installed(dir.path(), "0.8.0");
    let server = serve(good_release("v0.9.0", "0.9.0")).await;
    let outcome = check(&server, &exe, true).await.unwrap();
    assert_eq!(
        outcome,
        Outcome::Installed {
            version: Version::new(0, 9, 0),
            path: exe.clone(),
        }
    );
    assert_eq!(std::fs::read(&exe).unwrap(), script("0.9.0"));
    assert_eq!(binary_version(&exe).await, Some(Version::new(0, 9, 0)));
    assert!(
        leftovers(dir.path()).is_empty(),
        "{:?}",
        leftovers(dir.path())
    );
}

#[tokio::test]
async fn up_to_date_downloads_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let exe = installed(dir.path(), "0.8.0");
    for tag in ["v0.8.0", "v0.7.5"] {
        let server = serve(good_release(tag, "x")).await;
        let outcome = check(&server, &exe, true).await.unwrap();
        assert!(matches!(outcome, Outcome::UpToDate(_)));
        assert_eq!(*server.asked.lock().unwrap(), vec!["/o/r/releases/latest"]);
    }
    assert_eq!(std::fs::read(&exe).unwrap(), script("0.8.0"));
}

#[tokio::test]
async fn notify_only_reports_and_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let exe = installed(dir.path(), "0.8.0");
    let server = serve(good_release("v0.9.0", "0.9.0")).await;
    let outcome = check(&server, &exe, false).await.unwrap();
    assert_eq!(
        outcome,
        Outcome::Available {
            version: Version::new(0, 9, 0),
            reason: Reason::NotAsked,
        }
    );
    assert_eq!(std::fs::read(&exe).unwrap(), script("0.8.0"));
    assert_eq!(server.asked.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_bad_checksum_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let exe = installed(dir.path(), "0.8.0");
    let archive = release_archive(TARGET, &script("0.9.0"));
    let sums = format!("{}  {ARCHIVE}\n", "0".repeat(64));
    let server = serve(release("v0.9.0", archive, sums)).await;
    let err = check(&server, &exe, true).await.unwrap_err();
    assert!(err.to_string().contains("checksum mismatch"), "{err}");
    assert_eq!(std::fs::read(&exe).unwrap(), script("0.8.0"));
    assert!(leftovers(dir.path()).is_empty());
}

#[tokio::test]
async fn a_binary_that_is_not_the_release_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let exe = installed(dir.path(), "0.8.0");
    let server = serve(good_release("v0.9.0", "0.8.5")).await;
    let err = check(&server, &exe, true).await.unwrap_err();
    assert!(err.to_string().contains("reports version 0.8.5"), "{err}");
    assert_eq!(std::fs::read(&exe).unwrap(), script("0.8.0"));
    assert!(leftovers(dir.path()).is_empty());
}

#[tokio::test]
async fn a_missing_download_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let exe = installed(dir.path(), "0.8.0");
    let mut routes = good_release("v0.9.0", "0.9.0");
    routes.remove(&format!("/storage/{ARCHIVE}"));
    let server = serve(routes).await;
    let err = check(&server, &exe, true).await.unwrap_err();
    assert!(err.to_string().contains("404"), "{err}");
    assert_eq!(std::fs::read(&exe).unwrap(), script("0.8.0"));
    assert!(leftovers(dir.path()).is_empty());
}

#[tokio::test]
async fn already_installed_by_another_instance() {
    let dir = tempfile::tempdir().unwrap();
    // The file on disk is already the new release.
    let exe = installed(dir.path(), "0.9.0");
    let mut routes = HashMap::new();
    routes.insert(
        "/o/r/releases/latest".to_owned(),
        (
            302,
            vec![("location", "/o/r/releases/tag/v0.9.0".to_owned())],
            Vec::new(),
        ),
    );
    let server = serve(routes).await;
    let outcome = check(&server, &exe, true).await.unwrap();
    assert!(matches!(outcome, Outcome::Installed { .. }));
    assert_eq!(server.asked.lock().unwrap().len(), 1);
}

#[cfg(unix)]
#[tokio::test]
async fn a_folder_that_cannot_be_written_is_only_reported() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let exe = installed(dir.path(), "0.8.0");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
    // Root writes anyway: nothing to check there.
    let probe = dir.path().join("probe");
    if std::fs::write(&probe, b"").is_ok() {
        let _ = std::fs::remove_file(&probe);
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        return;
    }
    let server = serve(good_release("v0.9.0", "0.9.0")).await;
    let outcome = check(&server, &exe, true).await;
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        outcome.unwrap(),
        Outcome::Available {
            version: Version::new(0, 9, 0),
            reason: Reason::ReadOnly(dir.path().to_path_buf()),
        }
    );
    // Nothing was downloaded.
    assert_eq!(server.asked.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_latest_page_without_redirect_is_an_error() {
    let mut routes = HashMap::new();
    routes.insert(
        "/o/r/releases/latest".to_owned(),
        (200, Vec::new(), b"html".to_vec()),
    );
    let server = serve(routes).await;
    let dir = tempfile::tempdir().unwrap();
    let exe = installed(dir.path(), "0.8.0");
    assert!(check(&server, &exe, true).await.is_err());
}

#[test]
fn classifies_the_binary_path() {
    let home = Path::new("/home/u");
    let c = |p: &str, debug, cargo_home: Option<&str>| {
        classify(Path::new(p), debug, cargo_home.map(Path::new), Some(home))
    };
    let file = |p: &str| Install::File(PathBuf::from(p));
    assert_eq!(
        c("/home/u/.local/bin/databasetui", false, None),
        file("/home/u/.local/bin/databasetui")
    );
    assert_eq!(
        c("/usr/local/bin/databasetui", false, None),
        file("/usr/local/bin/databasetui")
    );
    // Debug builds and cargo's target folders.
    assert_eq!(
        c("/home/u/.local/bin/databasetui", true, None),
        Install::Dev
    );
    assert_eq!(
        c("/src/DatabaseTUI/target/release/databasetui", false, None),
        Install::Dev
    );
    assert_eq!(
        c(
            "/src/x/target/x86_64-unknown-linux-musl/release/databasetui",
            false,
            None
        ),
        Install::Dev
    );
    // A folder named release elsewhere is an install.
    assert_eq!(
        c("/opt/release/databasetui", false, None),
        file("/opt/release/databasetui")
    );
    // cargo install, in ~/.cargo/bin or $CARGO_HOME/bin.
    assert_eq!(
        c("/home/u/.cargo/bin/databasetui", false, None),
        Install::Cargo
    );
    assert_eq!(
        c("/opt/cargo/bin/databasetui", false, Some("/opt/cargo")),
        Install::Cargo
    );
    assert_eq!(
        c("/opt/cargo/bin/databasetui", false, None),
        file("/opt/cargo/bin/databasetui")
    );
}

#[test]
fn release_platforms_have_a_target() {
    if cfg!(any(target_os = "linux", target_os = "macos"))
        && cfg!(any(target_arch = "x86_64", target_arch = "aarch64"))
    {
        assert!(target().is_some());
    }
    assert!(current_version() >= Version::new(0, 8, 0));
}

#[test]
fn mode_reads_from_toml() {
    #[derive(Deserialize)]
    struct T {
        updates: Mode,
    }
    let m = |s: &str| toml::from_str::<T>(&format!("updates = \"{s}\"")).map(|t| t.updates);
    assert_eq!(m("auto").unwrap(), Mode::Auto);
    assert_eq!(m("notify").unwrap(), Mode::Notify);
    assert_eq!(m("off").unwrap(), Mode::Off);
    assert!(m("yes").is_err());
    assert_eq!(Mode::default(), Mode::Auto);
}
