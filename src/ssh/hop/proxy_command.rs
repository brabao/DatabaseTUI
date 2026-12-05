//! `ProxyCommand` (design §6.5): the hop's SSH connection runs over the
//! stdin and stdout of a command run with `sh -c` (never `$SHELL`, as in
//! OpenSSH). Its stderr is kept, the last lines of it, for the error shown
//! when the command exits before or during the handshake. The process is
//! killed when the connection is dropped.

use std::collections::VecDeque;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, BufReader, Join};
use tokio::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command};
use tokio::task::JoinHandle;

use crate::ssh::{HopLabel, SshError};

/// Lines of the command's stderr kept for the error message (Global
/// Constraints).
const STDERR_LINES: usize = 20;

/// The bytes kept of each stderr line.
const STDERR_LINE_BYTES: usize = 4096;

/// How long a failed handshake waits for the command to exit and for its
/// last stderr lines: a command that exits is usually already gone.
const EXIT_WAIT: Duration = Duration::from_millis(500);

/// A running `ProxyCommand`.
pub(super) struct ProxyCommand {
    /// Killed on drop (`kill_on_drop`).
    child: Child,
    /// The last lines of its stderr.
    stderr: Arc<Mutex<VecDeque<String>>>,
    /// Reads stderr until it closes.
    reader: JoinHandle<()>,
}

impl ProxyCommand {
    /// Starts `command` with `sh -c`; its stdout and stdin make the
    /// returned stream.
    pub(super) fn spawn(
        command: &str,
        hop: &HopLabel,
    ) -> Result<
        (
            ProxyCommand,
            impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
        ),
        SshError,
    > {
        let spawn_error = |message: String| SshError::Connect {
            hop: hop.clone(),
            message,
        };
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|e| spawn_error(format!("ProxyCommand: {e}")))?;
        let pipes = (child.stdout.take(), child.stdin.take(), child.stderr.take());
        let (Some(stdout), Some(stdin), Some(err)) = pipes else {
            // Invariant: the three were piped above.
            return Err(spawn_error("ProxyCommand: no pipes".to_owned()));
        };
        let stderr = Arc::new(Mutex::new(VecDeque::new()));
        let reader = tokio::spawn(keep_last_lines(err, stderr.clone()));
        let stream: Join<ChildStdout, ChildStdin> = tokio::io::join(stdout, stdin);
        Ok((
            ProxyCommand {
                child,
                stderr,
                reader,
            },
            stream,
        ))
    }

    /// The [`SshError::ProxyCommand`] for a command that has failed: exited
    /// with a code other than 0 or without one (a signal). It may take
    /// [`EXIT_WAIT`] to exit; `None` while it still runs or when it exited
    /// with 0.
    pub(super) async fn exit_error(&mut self, hop: &HopLabel) -> Option<SshError> {
        let status = match tokio::time::timeout(EXIT_WAIT, self.child.wait()).await {
            Ok(Ok(status)) => status,
            Ok(Err(_)) | Err(_) => return None,
        };
        if status.success() {
            return None;
        }
        // Its last words: stderr closes with the process (unless a child
        // of it keeps it open).
        let _ = tokio::time::timeout(EXIT_WAIT, &mut self.reader).await;
        let stderr = lock(&self.stderr)
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join("\n");
        Some(SshError::ProxyCommand {
            hop: hop.clone(),
            status: status.code(),
            stderr,
        })
    }
}

impl Drop for ProxyCommand {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

/// Reads `err` line by line until it closes, keeping the last
/// [`STDERR_LINES`] lines, each cut to [`STDERR_LINE_BYTES`] (not UTF-8 is
/// replaced). Memory stays bounded however long a line is.
async fn keep_last_lines(err: ChildStderr, lines: Arc<Mutex<VecDeque<String>>>) {
    let mut reader = BufReader::new(err);
    let mut line: Vec<u8> = Vec::new();
    loop {
        let chunk = match reader.fill_buf().await {
            Ok([]) | Err(_) => {
                if !line.is_empty() {
                    keep(&lines, &line);
                }
                return;
            }
            Ok(chunk) => chunk,
        };
        let (part, end) = match chunk.iter().position(|&b| b == b'\n') {
            Some(i) => (&chunk[..i], Some(i + 1)),
            None => (chunk, None),
        };
        let room = STDERR_LINE_BYTES.saturating_sub(line.len());
        line.extend_from_slice(&part[..part.len().min(room)]);
        let used = end.unwrap_or(chunk.len());
        reader.consume(used);
        if end.is_some() {
            keep(&lines, &line);
            line.clear();
        }
    }
}

/// Keeps `line` as the newest of the last [`STDERR_LINES`].
fn keep(lines: &Mutex<VecDeque<String>>, line: &[u8]) {
    let text = String::from_utf8_lossy(line);
    let mut kept = lock(lines);
    if kept.len() == STDERR_LINES {
        kept.pop_front();
    }
    kept.push_back(text.trim_end_matches('\r').to_owned());
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn hop() -> HopLabel {
        HopLabel {
            user: "u".into(),
            host: "h".into(),
            port: 22,
            via: None,
        }
    }

    #[tokio::test]
    async fn stream_is_the_commands_stdio() {
        let (_p, mut s) = ProxyCommand::spawn("cat", &hop()).unwrap();
        s.write_all(b"ping\n").await.unwrap();
        let mut buf = [0u8; 5];
        s.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ping\n");
    }

    #[tokio::test]
    async fn exit_keeps_the_last_twenty_stderr_lines() {
        let (mut p, _s) = ProxyCommand::spawn(
            "i=1; while [ $i -le 25 ]; do echo line$i >&2; i=$((i+1)); done; exit 4",
            &hop(),
        )
        .unwrap();
        match p.exit_error(&hop()).await {
            Some(SshError::ProxyCommand { status, stderr, .. }) => {
                assert_eq!(status, Some(4));
                let lines: Vec<&str> = stderr.lines().collect();
                assert_eq!(lines.len(), 20);
                assert_eq!(lines[0], "line6");
                assert_eq!(lines[19], "line25");
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn long_lines_are_cut_and_success_is_no_error() {
        let (mut p, _s) = ProxyCommand::spawn(
            "head -c 100000 /dev/zero | tr '\\0' x >&2; echo >&2; echo tail >&2; exit 2",
            &hop(),
        )
        .unwrap();
        // This checks what is kept of stderr, not how fast the command ends:
        // on a loaded machine the 100 KB pipeline can take longer than
        // `EXIT_WAIT`, so wait for the exit first (`exit_error` then gets
        // the same status again).
        p.child.wait().await.unwrap();
        match p.exit_error(&hop()).await {
            Some(SshError::ProxyCommand { status, stderr, .. }) => {
                assert_eq!(status, Some(2));
                let lines: Vec<&str> = stderr.lines().collect();
                assert_eq!(lines.len(), 2);
                assert_eq!(lines[0].len(), STDERR_LINE_BYTES);
                assert!(lines[0].bytes().all(|b| b == b'x'));
                assert_eq!(lines[1], "tail");
            }
            other => panic!("{other:?}"),
        }
        let (mut p, _s) = ProxyCommand::spawn("echo bye >&2; exit 0", &hop()).unwrap();
        assert_eq!(p.exit_error(&hop()).await, None);
    }

    #[tokio::test]
    async fn running_command_is_no_error() {
        let (mut p, _s) = ProxyCommand::spawn("sleep 5", &hop()).unwrap();
        assert_eq!(p.exit_error(&hop()).await, None);
    }
}
