//! Startup benchmark (design §6.7): the release binary in a pseudo-terminal,
//! timed from `spawn` to its first complete frame, over the heavy profile
//! of `common::heavy_home` and over an empty one.
//!
//! Run in release, with the output shown:
//!
//! ```text
//! cargo test --release --test startup_bench -- --ignored --nocapture
//! ```
//!
//! Each run answers the terminal's queries like a real terminal would (or,
//! in `silent_terminal_still_opens`, like one that answers nothing), waits
//! for the first frame, quits with `Ctrl+Q` and waits for the process to
//! end. Reads never block: everything waits on `poll` with a deadline, and a
//! child that misses one is killed, so a regression fails the test instead
//! of hanging it.
#![cfg(unix)]

mod common;

use std::io::Write;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use common::heavy_home;

/// The median the heavy profile must stay under (design §6.7).
const BUDGET: Duration = Duration::from_millis(200);
/// Runs per profile.
const RUNS: usize = 10;
/// Terminal size.
const COLS: u16 = 120;
const ROWS: u16 = 40;
/// How long a run may take to draw its first frame. Above crossterm's
/// 2 s wait for a terminal that never answers, so a query that came back
/// before the first frame still ends in a measured (and failing) run.
const FIRST_FRAME_DEADLINE: Duration = Duration::from_millis(2_500);
/// How long the process may take to end after `Ctrl+Q`: crossterm's 2 s
/// wait for the keyboard query (silent terminal), plus the app's 1 s grace
/// for pending writes, plus slack.
const EXIT_DEADLINE: Duration = Duration::from_secs(6);
/// After `Ctrl+Q`, how long before `Enter` is sent in case a confirmation
/// ("quit with unsaved files?") is open.
const CONFIRM_AFTER: Duration = Duration::from_millis(3_500);

/// The status bar's fullscreen toggle, drawn on every first frame of both
/// profiles (mouse and buttons on) whatever the key bindings say.
const STATUS_TEXT: &str = "⤢";

/// A terminal query and the answer the benchmark gives to it.
struct Query {
    name: &'static str,
    query: &'static [u8],
    /// `None`: not answered (as a terminal that does not know it).
    reply: Option<&'static [u8]>,
}

/// The terminal queries the app may send, and the answers of a terminal
/// without the kitty keyboard protocol (an xterm).
const QUERIES: &[Query] = &[
    // Cursor position report: row 1, column 1. Never sent since the
    // first frame stopped asking; answered so a regression is measured.
    Query {
        name: "cursor position (CSI 6n)",
        query: b"\x1b[6n",
        reply: Some(b"\x1b[1;1R"),
    },
    // The kitty keyboard flags: an xterm does not answer; the DA1 reply
    // below tells crossterm the protocol is unsupported.
    Query {
        name: "kitty keyboard flags (CSI ?u)",
        query: b"\x1b[?u",
        reply: None,
    },
    // Primary device attributes: a VT220 with ANSI colors.
    Query {
        name: "primary device attributes (CSI c)",
        query: b"\x1b[c",
        reply: Some(b"\x1b[?62;22c"),
    },
];

/// A child process on a pseudo-terminal; killed (and reaped) on drop, so a
/// failed assertion never leaves it running.
struct PtyChild {
    child: Child,
    master: OwnedFd,
    /// Everything the child wrote.
    output: Vec<u8>,
    /// How far `output` was searched for queries.
    scanned: usize,
    /// Whether queries are answered.
    answer: bool,
    /// How many times each of [`QUERIES`] was seen.
    seen: [usize; QUERIES.len()],
}

impl Drop for PtyChild {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Opens a pseudo-terminal of `COLS`x`ROWS`; returns `(master, slave)`,
/// both close-on-exec (the slave reaches the child as its stdio).
fn open_pty() -> (OwnedFd, OwnedFd) {
    let mut master: libc::c_int = -1;
    let mut slave: libc::c_int = -1;
    let mut size = libc::winsize {
        ws_row: ROWS,
        ws_col: COLS,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: `openpty` writes two descriptors into the two ints; a null
    // name and termios are allowed, and `size` outlives the call.
    let rc = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            // `*const` on Linux, `*mut` on macOS: a raw pointer fits both.
            std::ptr::addr_of_mut!(size),
        )
    };
    assert_eq!(rc, 0, "openpty: {}", std::io::Error::last_os_error());
    // SAFETY: `openpty` succeeded, so both are open descriptors owned by
    // nobody else.
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    for fd in [&master, &slave] {
        // SAFETY: plain flag changes on descriptors this function owns.
        unsafe {
            libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
        }
    }
    // SAFETY: as above.
    unsafe {
        let flags = libc::fcntl(master.as_raw_fd(), libc::F_GETFL);
        libc::fcntl(master.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK);
    }
    (master, slave)
}

impl PtyChild {
    /// Starts the release binary with `DATABASETUI_HOME=home` on a new
    /// pseudo-terminal, as the session leader with the terminal as its
    /// controlling one (crossterm opens `/dev/tty`).
    fn spawn(home: &Path, answer: bool) -> PtyChild {
        let (master, slave) = open_pty();
        let stdio = || Stdio::from(slave.try_clone().unwrap());
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_databasetui"));
        cmd.env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", home.join("user-home"))
            .env("TERM", "xterm-256color")
            .env("LANG", "en_US.UTF-8")
            .env(databasetui::paths::HOME_ENV, home)
            .env(
                "DBTUI_TRACE",
                std::env::var_os("DBTUI_TRACE").unwrap_or_default(),
            )
            .stdin(stdio())
            .stdout(stdio())
            .stderr(stdio());
        // SAFETY: runs in the forked child before `exec`, and only calls
        // `setsid` and `ioctl`, which are async-signal-safe.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                // Stdin is the slave: make it the controlling terminal.
                if libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd.spawn().expect("spawning databasetui");
        // Only the child keeps the slave open: its exit then ends reads.
        drop(slave);
        PtyChild {
            child,
            master,
            output: Vec::new(),
            scanned: 0,
            answer,
            seen: [0; QUERIES.len()],
        }
    }

    /// Reads what is available within `wait`, answering queries.
    fn pump(&mut self, wait: Duration) {
        let mut pfd = libc::pollfd {
            fd: self.master.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let ms = libc::c_int::try_from(wait.as_millis()).unwrap_or(libc::c_int::MAX);
        // SAFETY: one valid `pollfd` for the duration of the call.
        let n = unsafe { libc::poll(&mut pfd, 1, ms) };
        if n <= 0 {
            return;
        }
        let mut buf = [0u8; 16 * 1024];
        loop {
            // SAFETY: `buf` is valid for `buf.len()` bytes; the master is
            // non-blocking, so this returns at once.
            let got =
                unsafe { libc::read(self.master.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            let Ok(got) = usize::try_from(got) else {
                break; // EAGAIN, or EIO once the child closed the slave
            };
            if got == 0 {
                break;
            }
            self.output.extend_from_slice(&buf[..got]);
        }
        self.answer_queries();
    }

    /// Counts (and, when answering, answers) every query in the output not
    /// searched yet.
    fn answer_queries(&mut self) {
        let mut at = self.scanned;
        while at < self.output.len() {
            let rest = &self.output[at..];
            if let Some(i) = QUERIES.iter().position(|q| rest.starts_with(q.query)) {
                let q = &QUERIES[i];
                self.seen[i] += 1;
                if let (true, Some(reply)) = (self.answer, q.reply) {
                    self.write(reply);
                }
                at += q.query.len();
            } else if QUERIES.iter().any(|q| q.query.starts_with(rest)) {
                // A query split across two reads: found on the next one.
                break;
            } else {
                at += 1;
            }
        }
        self.scanned = at;
    }

    /// Writes to the terminal's input, retrying while the non-blocking
    /// master is full.
    fn write(&mut self, bytes: &[u8]) {
        let mut f = std::fs::File::from(self.master.try_clone().unwrap());
        let mut rest = bytes;
        let give_up = Instant::now() + Duration::from_secs(5);
        while !rest.is_empty() {
            match f.write(rest) {
                Ok(n) => rest = &rest[n..],
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::Interrupted
                    ) =>
                {
                    assert!(Instant::now() < give_up, "terminal input stayed full");
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(e) => panic!("writing to the terminal: {e}"),
            }
        }
    }

    /// Where `text` first appears in the output.
    fn find(&self, text: &str) -> Option<usize> {
        self.output
            .windows(text.len())
            .position(|w| w == text.as_bytes())
    }

    fn contains(&self, text: &str) -> bool {
        self.output
            .windows(text.len())
            .any(|w| w == text.as_bytes())
    }

    /// Waits for the first frame: the status bar's toggles and the active
    /// tab's title both drawn. `None` past `FIRST_FRAME_DEADLINE` or if the
    /// child ended first.
    fn first_frame(&mut self, start: Instant, title: &str) -> Option<Duration> {
        let deadline = start + FIRST_FRAME_DEADLINE;
        while Instant::now() < deadline {
            self.pump(Duration::from_millis(5));
            if self.contains(STATUS_TEXT) && self.contains(title) {
                return Some(start.elapsed());
            }
            if !matches!(self.child.try_wait(), Ok(None)) {
                return None;
            }
        }
        None
    }

    /// Sends `Ctrl+Q` (and `Enter` if the app is still up after
    /// `CONFIRM_AFTER`, for a confirmation) and waits for the exit.
    fn quit(&mut self) -> Option<ExitStatus> {
        self.write(b"\x11");
        let sent = Instant::now();
        let mut confirmed = false;
        while sent.elapsed() < EXIT_DEADLINE {
            self.pump(Duration::from_millis(10));
            if let Ok(Some(status)) = self.child.try_wait() {
                return Some(status);
            }
            if !confirmed && sent.elapsed() > CONFIRM_AFTER {
                self.write(b"\r");
                confirmed = true;
            }
        }
        None
    }

    /// The queries seen, as `name xN`.
    fn queries(&self) -> String {
        let seen: Vec<String> = QUERIES
            .iter()
            .zip(self.seen)
            .filter(|(_, n)| *n > 0)
            .map(|(q, n)| format!("{} x{n}", q.name))
            .collect();
        if seen.is_empty() {
            "none".into()
        } else {
            seen.join(", ")
        }
    }
}

/// One run: spawn, first frame, `linger` more (the child must stay up),
/// quit. Panics (killing the child) on a missed deadline or a failed exit.
fn run_once(home: &Path, title: &str, answer: bool, linger: Duration) -> (Duration, String) {
    let start = Instant::now();
    let mut child = PtyChild::spawn(home, answer);
    let Some(frame) = child.first_frame(start, title) else {
        let tail = String::from_utf8_lossy(&child.output);
        panic!(
            "no first frame within {FIRST_FRAME_DEADLINE:?} (queries: {}); output: {tail:?}",
            child.queries()
        );
    };
    let until = Instant::now() + linger;
    while Instant::now() < until {
        child.pump(Duration::from_millis(10));
    }
    assert!(
        matches!(child.child.try_wait(), Ok(None)),
        "the app ended on its own (queries: {})",
        child.queries()
    );
    let status = child.quit();
    assert!(
        status.is_some_and(|s| s.success()),
        "exit after Ctrl+Q: {status:?}"
    );
    (frame, child.queries())
}

/// `RUNS` runs over `home`; prints and returns the sorted times.
fn bench(label: &str, home: &Path, title: &str) -> Vec<Duration> {
    let mut times = Vec::new();
    let mut queries = String::new();
    for _ in 0..RUNS {
        let (t, q) = run_once(home, title, true, Duration::ZERO);
        times.push(t);
        queries = q;
    }
    times.sort();
    println!(
        "{label}: min {:.1} ms, median {:.1} ms, max {:.1} ms ({RUNS} runs; queries: {queries})",
        ms(times[0]),
        ms(median(&times)),
        ms(times[times.len() - 1]),
    );
    times
}

fn median(sorted: &[Duration]) -> Duration {
    let n = sorted.len();
    if n % 2 == 1 {
        sorted[n / 2]
    } else {
        (sorted[n / 2 - 1] + sorted[n / 2]) / 2
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

/// The empty profile's only tab.
const EMPTY_TITLE: &str = "console-1";

/// A profile with nothing but an empty `config.toml` (without one, the
/// welcome screen of the first start would stand before the first frame).
fn empty_home() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join("config")).unwrap();
    std::fs::write(home.path().join("config").join("config.toml"), "").unwrap();
    home
}

#[test]
#[ignore = "startup benchmark: run in release with --ignored"]
fn first_frame_under_budget() {
    let heavy = tempfile::tempdir().unwrap();
    let built = Instant::now();
    heavy_home::build(heavy.path());
    println!("heavy profile written in {:.0} ms", ms(built.elapsed()));
    let empty = empty_home();

    bench("empty profile", empty.path(), EMPTY_TITLE);
    let times = bench("heavy profile", heavy.path(), heavy_home::ACTIVE_TITLE);
    let median = median(&times);
    if cfg!(debug_assertions) {
        println!("debug build: the {BUDGET:?} budget is checked in release only");
    } else {
        assert!(median < BUDGET, "median {median:?} over {BUDGET:?}");
    }
}

#[test]
#[ignore = "startup benchmark: run in release with --ignored"]
fn silent_terminal_still_opens() {
    /// A terminal that never answers must not delay the first frame: the
    /// keyboard query (and its 2 s wait) comes after it.
    const SOON: Duration = Duration::from_millis(500);
    let empty = empty_home();
    let start = Instant::now();
    // Nothing answers: no reply to any query.
    let mut child = PtyChild::spawn(empty.path(), false);
    let Some(frame) = child.first_frame(start, EMPTY_TITLE) else {
        let tail = String::from_utf8_lossy(&child.output);
        panic!(
            "no first frame (queries: {}); output: {tail:?}",
            child.queries()
        );
    };
    println!(
        "silent terminal: first frame in {:.1} ms (queries: {})",
        ms(frame),
        child.queries()
    );
    assert!(frame < SOON, "first frame after {frame:?}");
    // The keyboard query is sent, and after the frame.
    let until = Instant::now() + Duration::from_secs(1);
    while child.find("\x1b[?u").is_none() && Instant::now() < until {
        child.pump(Duration::from_millis(5));
    }
    let query = child.find("\x1b[?u").expect("the keyboard query was sent");
    let drawn = child.find(STATUS_TEXT).expect("the frame was drawn");
    assert!(drawn < query, "the query came before the first frame");
    // Typed while crossterm still waits for the answer: must not be lost.
    let status = child.quit();
    assert!(
        status.is_some_and(|s| s.success()),
        "Ctrl+Q typed during the wait was lost: {status:?}"
    );
}
