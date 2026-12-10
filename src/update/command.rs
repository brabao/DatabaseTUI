//! `databasetui update`: check now and install the latest release over this
//! copy, whatever the `updates` setting says.

use super::{Install, Outcome, Reason, Request, Source, REPO_URL};

/// The usage of `update`.
pub const HELP: &str = "\
Usage: databasetui update [--check]

Installs the latest release over this copy of databasetui, in the same
folder. The archive's SHA-256 is checked against the release's SHA256SUMS,
as install.sh does.

Options:
  --check      Only say whether a newer release exists
  -h, --help   Print this help

The TUI does this on its own in the background and asks you to restart.
In config.toml: updates = \"auto\" (default), \"notify\" (only tell) or \"off\".

Exit codes: 0 up to date or updated; 1 error, or this copy cannot be updated
here (installed by cargo, a development build, a folder you cannot write).
";

/// Runs the command; returns the exit code. Messages go to stderr.
pub fn run(check_only: bool) -> i32 {
    let say = |msg: &str| eprintln!("databasetui update: {msg}");
    let Some(install) = super::this_install() else {
        say("error: cannot find this program's own file");
        return 1;
    };
    if let Install::Dev = install {
        say("this is a development build; update it from its source (git pull, cargo build)");
        return 1;
    }
    let Some(target) = super::target() else {
        say(&format!(
            "no release binary exists for this platform; build from source: cargo install --locked --git {REPO_URL}"
        ));
        return 1;
    };
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            say(&format!("error: cannot start the async runtime: {e}"));
            return 1;
        }
    };
    let current = super::current_version();
    let result = rt.block_on(async {
        let source = Source::github()?;
        say(&format!(
            "this is databasetui {current}; checking {REPO_URL}/releases"
        ));
        let log = |msg: &str| eprintln!("databasetui update: {msg}");
        let req = Request {
            source: &source,
            install: &install,
            current: &current,
            target,
            apply: !check_only,
            log: Some(&log),
        };
        super::run(&req).await
    });
    match result {
        Ok(outcome) => report(&outcome, &current, check_only, say),
        Err(e) => {
            say(&format!("error: {e}; nothing was changed"));
            1
        }
    }
}

/// Prints what `outcome` means and returns the exit code.
fn report(
    outcome: &Outcome,
    current: &semver::Version,
    check_only: bool,
    say: impl Fn(&str),
) -> i32 {
    match outcome {
        Outcome::UpToDate(latest) => {
            if latest < current {
                say(&format!(
                    "databasetui {current} is newer than the latest release ({latest})"
                ));
            } else {
                say(&format!("databasetui {current} is the latest release"));
            }
            0
        }
        Outcome::Installed { version, path } => {
            say(&format!(
                "installed databasetui {version} to {}",
                path.display()
            ));
            say("restart any databasetui still open to use it");
            0
        }
        Outcome::Available { version, reason } => {
            let available = format!("databasetui {version} is available (this is {current})");
            match reason {
                Reason::NotAsked => {
                    say(&format!(
                        "{available}; run `databasetui update` to install it"
                    ));
                    0
                }
                Reason::Cargo => {
                    say(&format!(
                        "{available}; this copy was installed by cargo, update it with: cargo install --locked --git {REPO_URL}"
                    ));
                    i32::from(!check_only)
                }
                Reason::ReadOnly(dir) => {
                    say(&format!(
                        "{available}, but {} is not writable; run `databasetui update` again as that folder's owner",
                        dir.display()
                    ));
                    i32::from(!check_only)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::path::PathBuf;

    fn lines(outcome: Outcome, check_only: bool) -> (i32, String) {
        let out = RefCell::new(String::new());
        let current = semver::Version::new(0, 8, 0);
        let code = report(&outcome, &current, check_only, |m| {
            out.borrow_mut().push_str(m);
            out.borrow_mut().push('\n');
        });
        (code, out.into_inner())
    }

    #[test]
    fn reports_each_outcome() {
        let v = semver::Version::new(0, 9, 0);
        let (code, text) = lines(Outcome::UpToDate(semver::Version::new(0, 8, 0)), false);
        assert_eq!(
            (code, text.as_str()),
            (0, "databasetui 0.8.0 is the latest release\n")
        );
        let (code, text) = lines(
            Outcome::Installed {
                version: v.clone(),
                path: PathBuf::from("/opt/bin/databasetui"),
            },
            false,
        );
        assert_eq!(code, 0);
        assert!(text.contains("installed databasetui 0.9.0 to /opt/bin/databasetui"));
        let avail = |reason| Outcome::Available {
            version: v.clone(),
            reason,
        };
        let (code, text) = lines(avail(Reason::NotAsked), true);
        assert_eq!(code, 0);
        assert!(text.contains("0.9.0 is available (this is 0.8.0)"));
        let (code, text) = lines(avail(Reason::Cargo), false);
        assert_eq!(code, 1);
        assert!(text.contains("cargo install --locked --git"));
        assert_eq!(lines(avail(Reason::Cargo), true).0, 0);
        let (code, text) = lines(
            avail(Reason::ReadOnly(PathBuf::from("/usr/local/bin"))),
            false,
        );
        assert_eq!(code, 1);
        assert!(text.contains("/usr/local/bin is not writable"));
    }
}
