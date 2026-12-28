//! The help texts of the CLI mode, written for a person or an AI agent
//! reading them once.

use super::CommandName;

/// The CLI part of `databasetui --help`.
pub(super) const COMMANDS: &str = "\
Commands (run without one to open the TUI):
  connections   List the saved connections
  schemas       List the schemas of a connection
  tables        List the tables and views of a schema
  describe      Show a table's columns, keys and indexes
  query         Run one SQL statement (on MongoDB, a mongosh-style script)
  mcp           Serve these operations to MCP clients (Claude, Codex, Grok, ...)
  update        Install the latest release over this copy (--check: only check)
  help <cmd>    Show a command's options (same as <cmd> --help)

Access rules (query):
  no flag                        read-only: queries only, enforced by the database too
  --write                        also writes, on connections not marked production
  --write --allow-production     also writes on production connections; destructive
                                 statements (DROP, TRUNCATE, DELETE/UPDATE without WHERE)
                                 are always refused on production
  MongoDB                        the same flags. With --write, administrative operations
                                 (runCommand other than reads, writes to admin, config,
                                 local or system.*) are still refused; on production
                                 also destructive ones (drop, dropDatabase, dropIndex,
                                 renameCollection, deleteMany({}), updateMany({}, ...),
                                 or a bulkWrite holding one of the last two)

MongoDB: query takes a mongosh-style script (several statements; the result is the
last one's, and what print wrote comes back as the log). A SELECT in it is translated
to an aggregate, with its columns in the order written. With --write it runs in one
transaction on a replica set or sharded cluster. On a standalone server, and for DDL
(createCollection, createView, createIndex, drop*, renameCollection), $out, $merge and
capped or time-series collections, it does not: the result says \"atomic\": false
(see 'query --help'). describe takes the whole collection name (a.b is the collection
a.b); the database comes from -d.

Groups: saved connections can be in a group (a company or client folder).
  --group <name>                 only the connections of that group (any case): lists
                                 them with 'connections', and finds -c there when two
                                 groups have a connection with the same name. A filter,
                                 not a barrier: to keep an agent inside one group, use
                                 'databasetui mcp --group <name>'

Passwords (never on the command line), first found wins:
  --password-stdin               first line of standard input
  DATABASETUI_PASSWORD_<GROUP>_<NAME>
                                 for a connection in a group (\"Sales\" in \"Acme\" ->
                                 DATABASETUI_PASSWORD_ACME_SALES); falls back to the
                                 variable without the group when no other saved
                                 connection has that name
  DATABASETUI_PASSWORD_<NAME>    <NAME>: connection name in upper case, every run of
                                 other characters than A-Z and 0-9 as _ (\"Sales Prod\"
                                 -> DATABASETUI_PASSWORD_SALES_PROD)
  DATABASETUI_PASSWORD           for --url connections only
  the OS keyring                 as the TUI saved it

Output: aligned text on a terminal, JSON otherwise (when an agent or a pipe reads it);
--format overrides. Errors in JSON go to standard output as {\"error\":{\"code\":...}}.

Exit codes:
  0 success   1 database, connection, SSH or password error   2 usage error
  3 refused by the access rules   4 timed out   130 interrupted

Examples:
  databasetui connections
  databasetui describe -c sales public.orders
  databasetui query -c production --group Acme \"select count(*) from invoices\"
  databasetui query -c sales \"select id, total from orders order by id desc\" --limit 20
";

/// Options shared by the commands that connect.
const CONNECTION_OPTIONS: &str = "\
Connection:
  -c, --connection <name>   saved connection, by name (any case) or id
      --group <name>        look -c up in this group only (needed when two groups have
                            a connection with that name). A filter: to keep an agent
                            inside one group, use 'databasetui mcp --group'
      --url <url>           ad-hoc connection instead: postgres://user@host:port/db,
                            mysql://..., mariadb://..., sqlite:<path>; options
                            ?sslmode=disable|prefer|require|verify-ca|verify-full.
                            MongoDB: mongodb://[user@]host[:port]/[db] (port 27017 by
                            default; one host only) or mongodb+srv://[user@]host/[db].
                            Counts as production unless --not-production. No password
                            in the URL: use DATABASETUI_PASSWORD or --password-stdin
      --not-production      the --url connection is not a production one
  -d, --database <name>     a database other than the connection's own
      --password-stdin      read the password from the first line of standard input
      --timeout <seconds>   limit for connecting plus running (default 30)
";

/// The usage of `mcp`.
const MCP_HELP: &str = "\
Usage: databasetui mcp [--write [--allow-production]] [--group <names>]
                       [--connections <names>] [--max-rows <rows>] [--timeout <seconds>]

Serves the saved connections to an MCP client (Claude Code, Claude Desktop, Codex,
the ChatGPT desktop app, Grok CLI, ...) over standard input and output. The client
starts it; you do not run it by hand. Whoever writes the client's configuration
sets what the agent may do: the agent cannot widen it.

Tools:
  list_connections   the connections this server sees, and what it allows on each
  list_schemas       the schemas of a connection
  list_tables        the tables and views of a schema
  describe_table     a table's columns, keys and indexes
  query              one read-only SQL statement, or a MongoDB script that only reads
  execute            one SQL statement that may write, or a MongoDB script that may write
                     (only with --write)

Options:
      --write               offer the execute tool (not on production connections)
      --allow-production    with --write, execute may also write on production
                            connections; destructive statements stay refused there
      --group <names>       only the connections of these groups (comma-separated, any
                            case). The agent cannot reach any other connection: the
                            others are not listed and are not found by name
      --connections <names> only these saved connections (names or ids, comma-separated;
                            with --group, looked up inside those groups)
      --max-rows <rows>     the most rows one call may ask for (default 1000; each call
                            returns 200 unless it asks for another limit)
      --timeout <seconds>   limit of each call, connecting included (default 30)

Passwords: DATABASETUI_PASSWORD_<GROUP>_<NAME> for a connection in a group, else
DATABASETUI_PASSWORD_<NAME> (set it in the client's \"env\" for the server)
or the OS keyring, as the TUI saved it. Never in the configuration's arguments.

Register it:
  claude mcp add databasetui -- databasetui mcp
  codex mcp add databasetui -- databasetui mcp
  grok mcp add databasetui -- databasetui mcp
  JSON clients: {\"mcpServers\": {\"databasetui\": {\"command\": \"databasetui\",
                 \"args\": [\"mcp\"], \"env\": {\"DATABASETUI_PASSWORD_SALES\": \"...\"}}}}

Example (writes allowed, outside production, two connections only):
  claude mcp add databasetui -- databasetui mcp --write --connections sales,stock

Example (one server per company: this one only sees the group Acme):
  claude mcp add databasetui-acme -- databasetui mcp --group Acme
";

/// The usage of one command.
pub fn command_help(name: CommandName) -> String {
    if name == CommandName::Mcp {
        return MCP_HELP.to_owned();
    }
    let (usage, about, specific, formats, example) = match name {
        CommandName::Connections => (
            "databasetui connections [--group <name>] [-f <format>]",
            "Lists the saved connections, groups first (alphabetically), then the ones\n\
             without a group: name, group, id, engine, target, database, production,\n\
             SSH and where the password comes from. Never shows a password.",
            "\
Filter:
      --group <name>        only the connections of this group (any case)
",
            "table, json, jsonl, csv, tsv, markdown",
            "databasetui connections -f json",
        ),
        CommandName::Schemas => (
            "databasetui schemas (-c <name> | --url <url>) [options]",
            "Lists the schemas (the databases, on MySQL and MariaDB).",
            "",
            "table, json, jsonl, csv, tsv, markdown",
            "databasetui schemas -c sales",
        ),
        CommandName::Tables => (
            "databasetui tables (-c <name> | --url <url>) [schema] [options]",
            "Lists the tables and views of a schema (default: the connection's default\n\
             schema, such as public or main).",
            "",
            "table, json, jsonl, csv, tsv, markdown",
            "databasetui tables -c sales public",
        ),
        CommandName::Describe => (
            "databasetui describe (-c <name> | --url <url>) <table | schema.table> [options]",
            "Shows a table's columns (type, nullable, default, primary key), its foreign\n\
             keys in both directions and its indexes. On MongoDB, a collection's fields\n\
             and indexes: give the whole collection name, and the database with -d.",
            "",
            "table, json, jsonl, csv, tsv, markdown",
            "databasetui describe -c sales public.orders -f json\n  \
             databasetui describe -c events orders -d shop",
        ),
        CommandName::Query => (
            "databasetui query (-c <name> | --url <url>) (<sql> | - | --file <path>) [options]",
            "Runs exactly one SQL statement, in its own transaction: committed when it\n\
             succeeds, rolled back on an error, a timeout or Ctrl+C. Read-only unless\n\
             --write. Use - to read the SQL from standard input.\n\n\
             On MongoDB, runs a mongosh-style script: several statements, the result\n\
             of the last one, and what print wrote as the log (\"log\" in JSON; above\n\
             the table, or on stderr in the other formats). Documents come out as\n\
             Extended JSON in json and jsonl. A SELECT is translated to an aggregate;\n\
             no other SQL statement runs. It reads only, unless --write.\n\n\
             A script that writes runs in one transaction on a replica set or sharded\n\
             cluster: all or nothing. Not on a standalone server, nor createCollection,\n\
             createView, createIndex, drop, dropIndex, dropDatabase, renameCollection,\n\
             $out, $merge and writes to capped or time-series collections: what was\n\
             written before one of these is committed first. The result of a script that\n\
             tried to write says \"atomic\": true or false; after an error, true means\n\
             nothing stayed and false that something may have (a note outside JSON).",
            "\
Query:
      --limit <rows>        at most this many rows (default 200, 0 for no limit); a cut
                            result says so (\"truncated\": true in JSON)
      --file <path>         read the SQL from a file
      --write               allow statements that write (not on production)
      --allow-production    with --write, allow writes on production connections;
                            destructive statements stay refused there
",
            "table, json, jsonl, csv, tsv, markdown, sql, html",
            "databasetui query -c sales \"select * from orders where id = 42\"\n  \
             databasetui query -c sales --write \"update orders set status = 'paid' where id = 42\"\n  \
             databasetui query -c events \"db.orders.find({status: 'paid'}).limit(5)\"\n  \
             databasetui query -c events \"select status, count(*) from orders group by status\"\n  \
             databasetui query -c events --write 'db.orders.updateOne({_id: 1}, {$set: {status: \"paid\"}})'",
        ),
        CommandName::Mcp => unreachable!("returned above"),
    };
    let mut out = format!("Usage: {usage}\n\n{about}\n\n");
    if name != CommandName::Connections {
        out.push_str(CONNECTION_OPTIONS);
        out.push('\n');
    }
    out.push_str(specific);
    if !specific.is_empty() {
        out.push('\n');
    }
    out.push_str(&format!(
        "Output:\n  -f, --format <format>     {formats}\n                            (default: table on a terminal, json otherwise)\n\n"
    ));
    out.push_str(
        "Exit codes: 0 success, 1 database or connection error, 2 usage error,\n\
         3 refused by the access rules, 4 timed out, 130 interrupted.\n\n",
    );
    out.push_str(&format!("Example:\n  {example}\n"));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Cli, Command, SqlSource};

    #[test]
    fn group_is_documented() {
        for c in CommandName::ALL {
            let text = command_help(c);
            assert!(text.contains("--group"), "{text}");
        }
        assert!(COMMANDS.contains("--group"));
        assert!(CONNECTION_OPTIONS.contains("databasetui mcp --group"));
    }

    #[test]
    fn mongo_writes_are_documented() {
        let query = command_help(CommandName::Query);
        assert!(!query.contains("always read-only"), "{query}");
        assert!(!COMMANDS.contains("always read-only"), "{COMMANDS}");
        for word in [
            "--write",
            "MongoDB",
            "\"atomic\"",
            "standalone",
            "createIndex",
            "drop",
            "$out",
            "capped",
            "time-series",
        ] {
            assert!(query.contains(word), "{word}: {query}");
        }
        assert!(COMMANDS.contains("MongoDB                        the same flags"));
        for word in ["--write", "deleteMany({})", "administrative", "\"atomic\""] {
            assert!(COMMANDS.contains(word), "{word}: {COMMANDS}");
        }
        for text in [query.as_str(), COMMANDS] {
            let words: Vec<&str> = text.split_whitespace().collect();
            let text = words.join(" ");
            assert!(text.contains("is translated to an aggregate"), "{text}");
        }
        // Both tools of `mcp` take scripts.
        for tool in [
            "one read-only SQL statement",
            "one SQL statement that may write",
        ] {
            let line = MCP_HELP.lines().find(|l| l.contains(tool));
            assert!(line.is_some_and(|l| l.contains("MongoDB")), "{tool}");
        }
    }

    /// The examples of `query --help`, split as a shell splits them, are command lines the
    /// parser takes, and the script of the MongoDB write reaches it whole.
    #[test]
    fn query_examples_parse() {
        let help = command_help(CommandName::Query);
        let examples = help.split_once("Example:\n").unwrap().1;
        let mut scripts = Vec::new();
        for line in examples.lines() {
            let out = std::process::Command::new("sh")
                .arg("-c")
                .arg(format!(
                    "databasetui() {{ printf '%s\\0' \"$@\"; }}\n{}",
                    line.trim()
                ))
                .output()
                .unwrap();
            assert!(out.status.success(), "{line}");
            let args: Vec<String> = String::from_utf8(out.stdout)
                .unwrap()
                .split_terminator('\0')
                .map(str::to_owned)
                .collect();
            match crate::cli::parse(&args) {
                Ok(Cli::Command(Command::Query {
                    sql: SqlSource::Arg(sql),
                    ..
                })) => scripts.push(sql),
                other => panic!("{line}: {other:?}"),
            }
        }
        assert!(
            scripts
                .iter()
                .any(|s| s == "db.orders.updateOne({_id: 1}, {$set: {status: \"paid\"}})"),
            "{scripts:?}"
        );
    }

    #[test]
    fn every_command_has_help() {
        for c in CommandName::ALL {
            let text = command_help(c);
            assert!(text.contains(c.as_str()), "{text}");
            assert!(text.contains("Example"), "{text}");
        }
        // MongoDB takes the whole collection name and the database with -d.
        assert!(command_help(CommandName::Describe)
            .contains("\n  databasetui describe -c events orders -d shop"));
    }
}
