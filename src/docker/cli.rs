//! Running the `docker` command.

use std::process::Stdio;

use async_trait::async_trait;

/// Docker could not be asked: the command is missing, the daemon is down,
/// or it failed; holds why (for the status line and logs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unavailable(pub String);

/// Runs the `docker` command (a fake one in tests).
#[async_trait]
pub trait Runner: Send + Sync {
    /// Runs `docker args…` and returns what it printed; `Err` when it
    /// could not run or failed.
    async fn run(&self, args: &[String]) -> Result<Vec<u8>, Unavailable>;
}

/// The real command: `DATABASETUI_DOCKER` (for instance `podman`), else
/// `docker`, from the `PATH`.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemRunner;

impl SystemRunner {
    /// The program run.
    pub fn program() -> String {
        std::env::var("DATABASETUI_DOCKER")
            .ok()
            .filter(|p| !p.trim().is_empty())
            .unwrap_or_else(|| "docker".to_string())
    }
}

#[async_trait]
impl Runner for SystemRunner {
    async fn run(&self, args: &[String]) -> Result<Vec<u8>, Unavailable> {
        let program = SystemRunner::program();
        let out = tokio::process::Command::new(&program)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // A timeout drops the future: the command must not outlive it.
            .kill_on_drop(true)
            .output()
            .await
            .map_err(|e| Unavailable(format!("{program}: {e}")))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let line = err.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
            return Err(Unavailable(format!("{program}: {}", line.trim())));
        }
        Ok(out.stdout)
    }
}
