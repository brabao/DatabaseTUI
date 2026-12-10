//! The command line: the TUI (no arguments), `--help`, `--version` and the
//! CLI mode's commands. Hand-written, so no parser dependency weighs on the
//! TUI's startup.

use std::path::PathBuf;
use std::time::Duration;

/// Default `--limit` of `query`.
pub const DEFAULT_LIMIT: usize = 200;
/// Default `--timeout`, in seconds.
pub const DEFAULT_TIMEOUT_SECS: u64 = 30;
/// Default `--max-rows` of `mcp`.
pub const DEFAULT_MAX_ROWS: usize = 1000;

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cli {
    /// Start the TUI.
    Run,
    /// Print the version and exit.
    Version,
    /// Print the general usage and exit.
    Help,
    /// Print one command's usage and exit.
    CommandHelp(CommandName),
    /// Run a CLI command.
    Command(Command),
    /// Install the latest release (`update`); only check with `--check`.
    Update {
        /// `--check`: only say whether a newer release exists.
        check_only: bool,
    },
    /// Print the usage of `update` and exit.
    UpdateHelp,
}

/// The CLI mode's commands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandName {
    /// `connections`
    Connections,
    /// `schemas`
    Schemas,
    /// `tables`
    Tables,
    /// `describe`
    Describe,
    /// `query`
    Query,
    /// `mcp`
    Mcp,
}

impl CommandName {
    /// Every command, in help order.
    pub const ALL: [CommandName; 6] = [
        CommandName::Connections,
        CommandName::Schemas,
        CommandName::Tables,
        CommandName::Describe,
        CommandName::Query,
        CommandName::Mcp,
    ];

    /// The command as typed.
    pub fn as_str(self) -> &'static str {
        match self {
            CommandName::Connections => "connections",
            CommandName::Schemas => "schemas",
            CommandName::Tables => "tables",
            CommandName::Describe => "describe",
            CommandName::Query => "query",
            CommandName::Mcp => "mcp",
        }
    }

    fn parse(s: &str) -> Option<CommandName> {
        CommandName::ALL.into_iter().find(|c| c.as_str() == s)
    }
}

/// Output format (`--format`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutFormat {
    /// Aligned text for people.
    Table,
    /// One JSON document.
    Json,
    /// One JSON object per line.
    Jsonl,
    /// Comma-separated values.
    Csv,
    /// Tab-separated values.
    Tsv,
    /// A Markdown table.
    Markdown,
    /// `INSERT` statements (`query` only).
    Sql,
    /// An HTML table (`query` only).
    Html,
}

impl OutFormat {
    fn parse(s: &str) -> Option<OutFormat> {
        Some(match s {
            "table" => OutFormat::Table,
            "json" => OutFormat::Json,
            "jsonl" => OutFormat::Jsonl,
            "csv" => OutFormat::Csv,
            "tsv" => OutFormat::Tsv,
            "markdown" | "md" => OutFormat::Markdown,
            "sql" => OutFormat::Sql,
            "html" => OutFormat::Html,
            _ => return None,
        })
    }
}

/// Which connection a command uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TargetSpec {
    /// A saved connection, by name or id (`-c`).
    Saved(String),
    /// An ad-hoc connection (`--url`); `production` unless `--not-production`.
    Url {
        /// The URL as given.
        url: String,
        /// Whether it counts as a production connection.
        production: bool,
    },
}

/// Where `query` reads its SQL from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SqlSource {
    /// The positional argument.
    Arg(String),
    /// Standard input (`-`).
    Stdin,
    /// A file (`--file`).
    File(PathBuf),
}

/// The connection options shared by the commands that connect.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnArgs {
    /// The connection.
    pub target: TargetSpec,
    /// A database other than the connection's own (`-d`).
    pub database: Option<String>,
    /// Connect plus run time limit (`--timeout`).
    pub timeout: Duration,
    /// Read the password from the first line of stdin.
    pub password_stdin: bool,
    /// `--group`: look the saved connection up in this group only.
    pub group: Option<String>,
}

/// The options of `mcp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpArgs {
    /// `--write`: offer the `execute` tool.
    pub write: bool,
    /// `--allow-production`: `execute` may write to production connections.
    pub allow_production: bool,
    /// `--connections`: the only connections the server sees (empty: all).
    pub connections: Vec<String>,
    /// `--group`: the only groups whose connections the server sees
    /// (empty: all).
    pub groups: Vec<String>,
    /// `--max-rows`: the highest `limit` a call may ask for.
    pub max_rows: usize,
    /// `--timeout`: the limit of each call, connecting included.
    pub timeout: Duration,
}

/// A parsed CLI command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// List the saved connections.
    Connections {
        /// `--format`, if given.
        format: Option<OutFormat>,
        /// `--group`: only the connections of this group.
        group: Option<String>,
    },
    /// List schemas.
    Schemas {
        /// `--format`, if given.
        format: Option<OutFormat>,
        /// The connection.
        conn: ConnArgs,
    },
    /// List tables and views of a schema.
    Tables {
        /// `--format`, if given.
        format: Option<OutFormat>,
        /// The connection.
        conn: ConnArgs,
        /// The schema (`None`: the connection's default).
        schema: Option<String>,
    },
    /// Describe one table.
    Describe {
        /// `--format`, if given.
        format: Option<OutFormat>,
        /// The connection.
        conn: ConnArgs,
        /// `table` or `schema.table`.
        table: String,
    },
    /// Run one SQL statement.
    Query {
        /// `--format`, if given.
        format: Option<OutFormat>,
        /// The connection.
        conn: ConnArgs,
        /// Where the SQL comes from.
        sql: SqlSource,
        /// Maximum rows (`None`: no limit).
        limit: Option<usize>,
        /// `--write`.
        write: bool,
        /// `--allow-production`.
        allow_production: bool,
    },
    /// Serve MCP on standard input and output.
    Mcp(McpArgs),
}

impl Command {
    /// The `--format` given, if any.
    pub fn format(&self) -> Option<OutFormat> {
        match self {
            Command::Connections { format, .. }
            | Command::Schemas { format, .. }
            | Command::Tables { format, .. }
            | Command::Describe { format, .. }
            | Command::Query { format, .. } => *format,
            Command::Mcp(_) => None,
        }
    }
}

/// Parses the arguments after the program name. `Err` holds the usage
/// message to print (exit code 2).
pub fn parse<I, S>(args: I) -> Result<Cli, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let args: Vec<String> = args.into_iter().map(|a| a.as_ref().to_owned()).collect();
    let Some(first) = args.first() else {
        return Ok(Cli::Run);
    };
    let only = |cli: Cli| match args.get(1) {
        Some(extra) => Err(usage(None, &format!("unexpected argument '{extra}'"))),
        None => Ok(cli),
    };
    match first.as_str() {
        "--version" | "-V" => return only(Cli::Version),
        "--help" | "-h" => return only(Cli::Help),
        "update" => return parse_update(&args[1..]),
        "help" => {
            return match args.get(1) {
                None => Ok(Cli::Help),
                Some(name) if name == "update" && args.len() == 2 => Ok(Cli::UpdateHelp),
                Some(name) => match CommandName::parse(name) {
                    Some(c) if args.len() == 2 => Ok(Cli::CommandHelp(c)),
                    Some(_) => Err(usage(None, &format!("unexpected argument '{}'", args[2]))),
                    None => Err(usage(None, &format!("unknown command '{name}'"))),
                },
            }
        }
        _ => {}
    }
    let Some(name) = CommandName::parse(first) else {
        return Err(usage(
            None,
            &if is_option(first) {
                format!("unknown option '{first}'")
            } else {
                format!("unknown command '{first}'")
            },
        ));
    };
    match parse_command(name, &args[1..]) {
        Ok(Some(cmd)) => Ok(Cli::Command(cmd)),
        Ok(None) => Ok(Cli::CommandHelp(name)),
        Err(msg) => Err(usage(Some(name), &msg)),
    }
}

/// The arguments of `update`.
fn parse_update(args: &[String]) -> Result<Cli, String> {
    let mut check_only = false;
    for arg in args {
        match arg.as_str() {
            "--check" => check_only = true,
            "-h" | "--help" => return Ok(Cli::UpdateHelp),
            other => {
                let msg = if is_option(other) {
                    format!("unknown option '{other}'")
                } else {
                    format!("unexpected argument '{other}'")
                };
                return Err(format!(
                    "databasetui: {msg}\nTry 'databasetui update --help'."
                ));
            }
        }
    }
    Ok(Cli::Update { check_only })
}

/// The usage error text: the message and where to read more.
fn usage(cmd: Option<CommandName>, msg: &str) -> String {
    let help = match cmd {
        Some(c) => format!("databasetui {} --help", c.as_str()),
        None => "databasetui --help".to_owned(),
    };
    format!("databasetui: {msg}\nTry '{help}'.")
}

/// Whether `arg` is an option rather than a positional argument: it starts
/// with `-`, is not `-` alone and holds no white space (SQL starting with a
/// `--` comment is positional).
fn is_option(arg: &str) -> bool {
    arg.len() > 1 && arg.starts_with('-') && !arg.chars().any(char::is_whitespace)
}

/// The options of the CLI commands: canonical name, aliases, whether it
/// takes a value, and the commands it applies to.
struct OptSpec {
    name: &'static str,
    short: Option<&'static str>,
    value: bool,
    applies: fn(CommandName) -> bool,
}

fn not_mcp(c: CommandName) -> bool {
    c != CommandName::Mcp
}
fn connecting(c: CommandName) -> bool {
    !matches!(c, CommandName::Connections | CommandName::Mcp)
}
fn timed(c: CommandName) -> bool {
    c != CommandName::Connections
}
fn query_only(c: CommandName) -> bool {
    c == CommandName::Query
}
fn writing(c: CommandName) -> bool {
    matches!(c, CommandName::Query | CommandName::Mcp)
}
fn mcp_only(c: CommandName) -> bool {
    c == CommandName::Mcp
}
fn every_command(_: CommandName) -> bool {
    true
}

const OPTIONS: [OptSpec; 14] = [
    OptSpec {
        name: "--group",
        short: None,
        value: true,
        applies: every_command,
    },
    OptSpec {
        name: "--connection",
        short: Some("-c"),
        value: true,
        applies: connecting,
    },
    OptSpec {
        name: "--url",
        short: None,
        value: true,
        applies: connecting,
    },
    OptSpec {
        name: "--database",
        short: Some("-d"),
        value: true,
        applies: connecting,
    },
    OptSpec {
        name: "--format",
        short: Some("-f"),
        value: true,
        applies: not_mcp,
    },
    OptSpec {
        name: "--timeout",
        short: None,
        value: true,
        applies: timed,
    },
    OptSpec {
        name: "--not-production",
        short: None,
        value: false,
        applies: connecting,
    },
    OptSpec {
        name: "--password-stdin",
        short: None,
        value: false,
        applies: connecting,
    },
    OptSpec {
        name: "--limit",
        short: None,
        value: true,
        applies: query_only,
    },
    OptSpec {
        name: "--write",
        short: None,
        value: false,
        applies: writing,
    },
    OptSpec {
        name: "--allow-production",
        short: None,
        value: false,
        applies: writing,
    },
    OptSpec {
        name: "--connections",
        short: None,
        value: true,
        applies: mcp_only,
    },
    OptSpec {
        name: "--max-rows",
        short: None,
        value: true,
        applies: mcp_only,
    },
    OptSpec {
        name: "--file",
        short: None,
        value: true,
        applies: query_only,
    },
];

/// Parses a command's arguments. `Ok(None)`: `--help` was asked for.
fn parse_command(name: CommandName, args: &[String]) -> Result<Option<Command>, String> {
    use std::collections::BTreeMap;
    let mut opts: BTreeMap<&'static str, Option<String>> = BTreeMap::new();
    let mut positional: Vec<String> = Vec::new();
    let mut i = 0;
    let mut end_of_options = false;
    while i < args.len() {
        let arg = &args[i];
        i += 1;
        if end_of_options || !is_option(arg) {
            positional.push(arg.clone());
            continue;
        }
        if arg == "--" {
            end_of_options = true;
            continue;
        }
        if arg == "--help" || arg == "-h" {
            return Ok(None);
        }
        let (key, inline) = match arg.split_once('=') {
            Some((k, v)) if k.starts_with("--") => (k, Some(v.to_owned())),
            _ => (arg.as_str(), None),
        };
        let spec = OPTIONS
            .iter()
            .find(|o| o.name == key || o.short == Some(key))
            .ok_or_else(|| format!("unknown option '{key}'"))?;
        if !(spec.applies)(name) {
            return Err(format!(
                "'{}' does not apply to '{}'",
                spec.name,
                name.as_str()
            ));
        }
        let value = if spec.value {
            match inline {
                Some(v) => Some(v),
                None => {
                    let v = args
                        .get(i)
                        .ok_or_else(|| format!("'{key}' needs a value"))?;
                    i += 1;
                    Some(v.clone())
                }
            }
        } else {
            if inline.is_some() {
                return Err(format!("'{}' takes no value", spec.name));
            }
            None
        };
        if opts.insert(spec.name, value).is_some() {
            return Err(format!("'{}' given twice", spec.name));
        }
    }

    let flag = |n: &str| opts.contains_key(n);
    let val = |n: &str| opts.get(n).cloned().flatten();

    let format = match val("--format") {
        None => None,
        Some(f) => {
            let parsed = OutFormat::parse(&f).ok_or_else(|| format!("unknown format '{f}'"))?;
            if matches!(parsed, OutFormat::Sql | OutFormat::Html) && name != CommandName::Query {
                return Err(format!("format '{f}' applies only to 'query'"));
            }
            Some(parsed)
        }
    };

    let max_positional = match name {
        CommandName::Connections | CommandName::Schemas | CommandName::Mcp => 0,
        CommandName::Tables | CommandName::Describe | CommandName::Query => 1,
    };
    if let Some(extra) = positional.get(max_positional) {
        return Err(format!("unexpected argument '{extra}'"));
    }
    let mut positional = positional.into_iter();

    if name == CommandName::Connections {
        return Ok(Some(Command::Connections {
            format,
            group: val("--group"),
        }));
    }
    let timeout = match val("--timeout") {
        None => Duration::from_secs(DEFAULT_TIMEOUT_SECS),
        Some(t) => match t.parse::<u64>() {
            Ok(n) if n > 0 => Duration::from_secs(n),
            _ => return Err(format!("invalid --timeout '{t}' (seconds, at least 1)")),
        },
    };
    let write = flag("--write");
    let allow_production = flag("--allow-production");
    if allow_production && !write {
        return Err("--allow-production needs --write".into());
    }
    if name == CommandName::Mcp {
        let connections = match val("--connections") {
            None => Vec::new(),
            Some(list) => {
                let names: Vec<String> = list
                    .split(',')
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .map(str::to_owned)
                    .collect();
                if names.is_empty() {
                    return Err(format!(
                        "invalid --connections '{list}' (names, comma-separated)"
                    ));
                }
                names
            }
        };
        let groups = match val("--group") {
            None => Vec::new(),
            Some(list) => {
                let names: Vec<String> = list
                    .split(',')
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .map(str::to_owned)
                    .collect();
                if names.is_empty() {
                    return Err(format!(
                        "invalid --group '{list}' (groups, comma-separated)"
                    ));
                }
                names
            }
        };
        let max_rows = match val("--max-rows") {
            None => DEFAULT_MAX_ROWS,
            Some(m) => match m.parse::<usize>() {
                Ok(n) if n > 0 => n,
                _ => return Err(format!("invalid --max-rows '{m}' (rows, at least 1)")),
            },
        };
        return Ok(Some(Command::Mcp(McpArgs {
            write,
            allow_production,
            connections,
            groups,
            max_rows,
            timeout,
        })));
    }

    let target = match (val("--connection"), val("--url")) {
        (Some(_), Some(_)) => return Err("use --connection or --url, not both".into()),
        (None, None) => return Err(format!("'{}' needs --connection or --url", name.as_str())),
        (Some(c), None) => {
            if flag("--not-production") {
                return Err("--not-production applies only to --url".into());
            }
            TargetSpec::Saved(c)
        }
        (None, Some(_)) if flag("--group") => {
            return Err("--group applies only to saved connections (--connection)".into())
        }
        (None, Some(url)) => TargetSpec::Url {
            url,
            production: !flag("--not-production"),
        },
    };
    let conn = ConnArgs {
        target,
        database: val("--database"),
        timeout,
        password_stdin: flag("--password-stdin"),
        group: val("--group"),
    };

    Ok(Some(match name {
        CommandName::Connections | CommandName::Mcp => unreachable!("handled above"),
        CommandName::Schemas => Command::Schemas { format, conn },
        CommandName::Tables => Command::Tables {
            format,
            conn,
            schema: positional.next(),
        },
        CommandName::Describe => Command::Describe {
            format,
            conn,
            table: positional.next().ok_or_else(|| {
                "'describe' needs a table name (table or schema.table)".to_owned()
            })?,
        },
        CommandName::Query => {
            let sources: Vec<SqlSource> = positional
                .map(|p| {
                    if p == "-" {
                        SqlSource::Stdin
                    } else {
                        SqlSource::Arg(p)
                    }
                })
                .chain(val("--file").map(|f| SqlSource::File(PathBuf::from(f))))
                .collect();
            let [sql] = <[SqlSource; 1]>::try_from(sources).map_err(|_| {
                "'query' needs exactly one SQL source: an argument, - (stdin) or --file".to_owned()
            })?;
            if conn.password_stdin && sql == SqlSource::Stdin {
                return Err(
                    "--password-stdin and - (SQL from stdin) cannot be used together".into(),
                );
            }
            let limit = match val("--limit") {
                None => Some(DEFAULT_LIMIT),
                Some(l) => match l.parse::<usize>() {
                    Ok(0) => None,
                    Ok(n) => Some(n),
                    Err(_) => return Err(format!("invalid --limit '{l}' (rows; 0 for no limit)")),
                },
            };
            Command::Query {
                format,
                conn,
                sql,
                limit,
                write,
                allow_production,
            }
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cmd(args: &[&str]) -> Command {
        match parse(args.iter().copied()) {
            Ok(Cli::Command(c)) => c,
            other => panic!("{args:?}: {other:?}"),
        }
    }

    fn err(args: &[&str]) -> String {
        match parse(args.iter().copied()) {
            Err(e) => e,
            other => panic!("{args:?} should fail: {other:?}"),
        }
    }

    fn saved(name: &str) -> ConnArgs {
        ConnArgs {
            target: TargetSpec::Saved(name.into()),
            database: None,
            timeout: Duration::from_secs(30),
            password_stdin: false,
            group: None,
        }
    }

    #[test]
    fn group_option() {
        assert_eq!(
            cmd(&["connections", "--group", "Vebi"]),
            Command::Connections {
                format: None,
                group: Some("Vebi".into())
            }
        );
        assert_eq!(
            cmd(&["query", "-c", "x", "--group", "Vebi", "select 1"]),
            Command::Query {
                format: None,
                conn: ConnArgs {
                    group: Some("Vebi".into()),
                    ..saved("x")
                },
                sql: SqlSource::Arg("select 1".into()),
                limit: Some(200),
                write: false,
                allow_production: false,
            }
        );
        assert!(err(&[
            "query",
            "--url",
            "postgres://u@h/db",
            "--group",
            "V",
            "select 1"
        ])
        .contains("--group applies only to saved connections (--connection)"));
    }

    #[test]
    fn parses_each_command() {
        assert_eq!(
            cmd(&["query", "-c", "vendas", "select 1"]),
            Command::Query {
                format: None,
                conn: saved("vendas"),
                sql: SqlSource::Arg("select 1".into()),
                limit: Some(200),
                write: false,
                allow_production: false,
            }
        );
        assert_eq!(
            cmd(&["connections", "-f", "json"]),
            Command::Connections {
                format: Some(OutFormat::Json),
                group: None,
            }
        );
        assert_eq!(
            cmd(&["describe", "-c", "x", "s.t"]),
            Command::Describe {
                format: None,
                conn: saved("x"),
                table: "s.t".into()
            }
        );
        assert_eq!(
            cmd(&["tables", "--url", "postgres://u@h/db", "public"]),
            Command::Tables {
                format: None,
                conn: ConnArgs {
                    target: TargetSpec::Url {
                        url: "postgres://u@h/db".into(),
                        production: true
                    },
                    ..saved("")
                },
                schema: Some("public".into())
            }
        );
        assert_eq!(
            cmd(&[
                "query",
                "--url=sqlite:a.db",
                "--not-production",
                "-",
                "--write",
                "-d",
                "other",
                "--timeout",
                "5",
                "--format=csv"
            ]),
            Command::Query {
                format: Some(OutFormat::Csv),
                conn: ConnArgs {
                    target: TargetSpec::Url {
                        url: "sqlite:a.db".into(),
                        production: false
                    },
                    database: Some("other".into()),
                    timeout: Duration::from_secs(5),
                    password_stdin: false,
                    group: None,
                },
                sql: SqlSource::Stdin,
                limit: Some(200),
                write: true,
                allow_production: false,
            }
        );
        assert_eq!(
            cmd(&["schemas", "-c", "x", "--password-stdin"]),
            Command::Schemas {
                format: None,
                conn: ConnArgs {
                    password_stdin: true,
                    ..saved("x")
                }
            }
        );
        assert!(matches!(
            cmd(&["query", "-c", "x", "--file", "q.sql", "--write", "--allow-production"]),
            Command::Query { sql: SqlSource::File(p), write: true, allow_production: true, .. }
                if p == std::path::Path::new("q.sql")
        ));
    }

    #[test]
    fn limit_zero_means_unlimited() {
        assert!(matches!(
            cmd(&["query", "-c", "x", "--limit", "0", "select 1"]),
            Command::Query { limit: None, .. }
        ));
        assert!(matches!(
            cmd(&["query", "-c", "x", "--limit", "7", "select 1"]),
            Command::Query { limit: Some(7), .. }
        ));
    }

    #[test]
    fn usage_errors() {
        let cases: [(&[&str], &str); 16] = [
            (
                &["schemas", "-c", "a", "--url", "sqlite:x"],
                "--connection or --url, not both",
            ),
            (&["schemas"], "needs --connection or --url"),
            (
                &["query", "-c", "a", "--allow-production", "select 1"],
                "--allow-production needs --write",
            ),
            (
                &["schemas", "-c", "a", "--not-production"],
                "--not-production applies only to --url",
            ),
            (
                &["query", "-c", "a", "--password-stdin", "-"],
                "cannot be used together",
            ),
            (&["query", "-c", "a"], "exactly one SQL source"),
            (
                &["query", "-c", "a", "select 1", "--file", "f"],
                "exactly one SQL source",
            ),
            (
                &["tables", "-c", "a", "--write"],
                "'--write' does not apply to 'tables'",
            ),
            (
                &["schemas", "-c", "a", "-f", "yaml"],
                "unknown format 'yaml'",
            ),
            (
                &["connections", "-f", "sql"],
                "format 'sql' applies only to 'query'",
            ),
            (
                &["query", "-c", "a", "--timeout", "0", "select 1"],
                "invalid --timeout '0'",
            ),
            (
                &["query", "-c", "a", "--limit", "x", "select 1"],
                "invalid --limit 'x'",
            ),
            (&["foo"], "unknown command 'foo'"),
            (&["schemas", "-c"], "'-c' needs a value"),
            (&["describe", "-c", "a"], "needs a table name"),
            (&["schemas", "-c", "a", "-c", "b"], "given twice"),
        ];
        for (args, want) in cases {
            let e = err(args);
            assert!(e.contains(want), "{args:?}: {e}");
        }
        assert!(err(&["--nope"]).contains("unknown option '--nope'"));
        assert!(err(&["query", "-c", "a", "--bogus", "x"]).contains("unknown option '--bogus'"));
        assert!(err(&["connections", "extra"]).contains("unexpected argument 'extra'"));
        assert!(err(&["--version", "extra"]).contains("unexpected argument 'extra'"));
    }

    #[test]
    fn sql_starting_with_dash_is_positional() {
        assert!(matches!(
            cmd(&["query", "-c", "x", "-- top\nselect 1"]),
            Command::Query { sql: SqlSource::Arg(s), .. } if s == "-- top\nselect 1"
        ));
        assert!(matches!(
            cmd(&["query", "-c", "x", "--", "-1"]),
            Command::Query { sql: SqlSource::Arg(s), .. } if s == "-1"
        ));
    }

    #[test]
    fn mcp_defaults() {
        assert_eq!(
            cmd(&["mcp"]),
            Command::Mcp(McpArgs {
                write: false,
                allow_production: false,
                connections: vec![],
                groups: vec![],
                max_rows: 1000,
                timeout: Duration::from_secs(30),
            })
        );
    }

    #[test]
    fn mcp_groups() {
        match cmd(&["mcp", "--group", "Vebi, Gestcom"]) {
            Command::Mcp(a) => assert_eq!(a.groups, ["Vebi", "Gestcom"]),
            other => panic!("{other:?}"),
        }
        assert!(err(&["mcp", "--group", ","]).contains("invalid --group"));
    }

    #[test]
    fn mcp_flags() {
        assert_eq!(
            cmd(&[
                "mcp",
                "--write",
                "--allow-production",
                "--connections",
                "a, b,c",
                "--max-rows",
                "50",
                "--timeout",
                "5",
            ]),
            Command::Mcp(McpArgs {
                write: true,
                allow_production: true,
                connections: vec!["a".into(), "b".into(), "c".into()],
                groups: vec![],
                max_rows: 50,
                timeout: Duration::from_secs(5),
            })
        );
        assert_eq!(cmd(&["mcp"]).format(), None);
    }

    #[test]
    fn mcp_allow_production_needs_write() {
        assert!(err(&["mcp", "--allow-production"]).contains("--allow-production needs --write"));
    }

    #[test]
    fn mcp_rejects_cli_options() {
        assert!(err(&["mcp", "-c", "x"]).contains("does not apply to 'mcp'"));
        assert!(err(&["mcp", "--format", "json"]).contains("does not apply to 'mcp'"));
        assert!(err(&["mcp", "--password-stdin"]).contains("does not apply to 'mcp'"));
        assert!(err(&["mcp", "x"]).contains("unexpected argument 'x'"));
        assert!(err(&["mcp", "--max-rows", "0"]).contains("--max-rows"));
        assert!(err(&["mcp", "--connections", " , "]).contains("--connections"));
        assert!(err(&["query", "-c", "x", "--max-rows", "5", "select 1"])
            .contains("does not apply to 'query'"));
    }

    #[test]
    fn mcp_help() {
        assert_eq!(
            parse(["mcp", "--help"]),
            Ok(Cli::CommandHelp(CommandName::Mcp))
        );
        assert_eq!(
            parse(["help", "mcp"]),
            Ok(Cli::CommandHelp(CommandName::Mcp))
        );
    }

    #[test]
    fn help_forms() {
        let p = |a: &[&str]| parse(a.iter().copied()).unwrap();
        assert_eq!(
            p(&["query", "--help"]),
            Cli::CommandHelp(CommandName::Query)
        );
        assert_eq!(p(&["tables", "-h"]), Cli::CommandHelp(CommandName::Tables));
        assert_eq!(p(&["help", "query"]), Cli::CommandHelp(CommandName::Query));
        assert_eq!(p(&["help"]), Cli::Help);
        assert_eq!(p(&[]), Cli::Run);
        assert_eq!(p(&["--version"]), Cli::Version);
        assert_eq!(p(&["-V"]), Cli::Version);
        assert_eq!(p(&["--help"]), Cli::Help);
        assert!(err(&["help", "nope"]).contains("unknown command 'nope'"));
    }

    #[test]
    fn update_forms() {
        let p = |a: &[&str]| parse(a.iter().copied()).unwrap();
        assert_eq!(p(&["update"]), Cli::Update { check_only: false });
        assert_eq!(p(&["update", "--check"]), Cli::Update { check_only: true });
        assert_eq!(p(&["update", "--help"]), Cli::UpdateHelp);
        assert_eq!(p(&["update", "-h"]), Cli::UpdateHelp);
        assert_eq!(p(&["help", "update"]), Cli::UpdateHelp);
        let e = err(&["update", "--force"]);
        assert!(e.contains("unknown option '--force'"), "{e}");
        assert!(e.contains("databasetui update --help"), "{e}");
        assert!(err(&["update", "now"]).contains("unexpected argument 'now'"));
    }
}
