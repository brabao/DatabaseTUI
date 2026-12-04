//! The command line: `--version`, `--help` and nothing else (hand-written,
//! so no parser dependency weighs on startup).

use crate::paths::AppPaths;

/// What the command line asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cli {
    /// Start the application.
    Run,
    /// Print the version and exit.
    Version,
    /// Print the usage and exit.
    Help,
}

/// Parses the arguments after the program name. Any argument other than
/// `--version`/`-V` and `--help`/`-h` is an error carrying the message to
/// print. Exactly one option, or none, is accepted.
pub fn parse<I, S>(args: I) -> Result<Cli, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut args = args.into_iter();
    let first = args.next();
    if let Some(extra) = args.next() {
        return Err(format!(
            "databasetui: unexpected argument '{}'\nTry 'databasetui --help'.",
            extra.as_ref()
        ));
    }
    match first.as_ref().map(AsRef::as_ref) {
        None => Ok(Cli::Run),
        Some("--version" | "-V") => Ok(Cli::Version),
        Some("--help" | "-h") => Ok(Cli::Help),
        Some(other) if other.starts_with('-') => Err(format!(
            "databasetui: unknown option '{other}'\nTry 'databasetui --help'."
        )),
        Some(other) => Err(format!(
            "databasetui: unexpected argument '{other}'\nTry 'databasetui --help'."
        )),
    }
}

/// The `--version` line.
pub fn version_text() -> String {
    format!("databasetui {}", env!("CARGO_PKG_VERSION"))
}

/// The `--help` text: usage, the folders this platform uses and the docs
/// link. `paths` is `None` when the folders cannot be determined.
pub fn help_text(paths: Option<&AppPaths>) -> String {
    let mut out = format!(
        "{}\n{}\n\nUsage: databasetui [OPTIONS]\n\nOptions:\n  -h, --help     Print this help\n  -V, --version  Print the version\n",
        version_text(),
        env!("CARGO_PKG_DESCRIPTION"),
    );
    if let Some(p) = paths {
        out.push_str(&format!(
            "\nFiles (set DATABASETUI_HOME to move all of them):\n  config.toml, connections.toml, snippets.toml  {}\n  history, session, workspace                   {}\n",
            p.config_dir.display(),
            p.data_dir.display(),
        ));
    }
    out.push_str(&format!(
        "\nDocumentation: {}\n",
        env!("CARGO_PKG_REPOSITORY")
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses() {
        assert_eq!(parse::<_, &str>([]), Ok(Cli::Run));
        assert_eq!(parse(["--version"]), Ok(Cli::Version));
        assert_eq!(parse(["-V"]), Ok(Cli::Version));
        assert_eq!(parse(["--help"]), Ok(Cli::Help));
        assert_eq!(parse(["-h"]), Ok(Cli::Help));
        let e = parse(["--x"]).unwrap_err();
        assert!(e.contains("unknown option '--x'"), "{e}");
        let e = parse(["a"]).unwrap_err();
        assert!(e.contains("unexpected argument 'a'"), "{e}");
        let e = parse(["--version", "extra"]).unwrap_err();
        assert!(e.contains("unexpected argument 'extra'"), "{e}");
    }
}
