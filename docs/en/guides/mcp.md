---
title: MCP server for AI agents
description: Serve your saved connections to Claude, Codex, ChatGPT, Grok and other MCP clients, read-only unless you allow writes.
---

`databasetui mcp` serves your saved connections to AI agents through the
[Model Context Protocol](https://modelcontextprotocol.io). The agent's app (Claude Code,
Claude Desktop, Codex, the ChatGPT desktop app, Grok CLI and others) starts it and calls
its tools: list the connections, explore schemas and tables, and run SQL. It does what the
[command line](cli.md) does, with three differences:

- **You set the permissions once, in the client's configuration.** The agent cannot widen
  them: there is no flag for it to pass.
- **Writes are a separate tool.** Clients ask before running a tool, so you can allow the
  reads for good and still approve each write.
- **Connections stay open between calls**, SSH tunnels included, so each query skips the
  connecting.

The server runs on your machine and speaks over standard input and output; nothing
listens on the network.

## Register it

Claude Code:

```sh
claude mcp add databasetui -- databasetui mcp
```

Codex, and the ChatGPT desktop app (which reads Codex's configuration):

```sh
codex mcp add databasetui -- databasetui mcp
```

or in `~/.codex/config.toml`:

```toml
[mcp_servers.databasetui]
command = "databasetui"
args = ["mcp"]
```

Grok CLI:

```sh
grok mcp add databasetui -- databasetui mcp
```

Claude Desktop and other clients with a JSON configuration (`mcpServers`):

```json
{
  "mcpServers": {
    "databasetui": { "command": "databasetui", "args": ["mcp"] }
  }
}
```

If the client cannot find the program, give the full path of `databasetui` (`which
databasetui` prints it). The options below go after `mcp`, as more arguments.

## Permissions

| Server started with | Normal connection | Production connection |
|---|---|---|
| `databasetui mcp` | read-only | read-only |
| `databasetui mcp --write` | writes allowed, through `execute` | read-only |
| `databasetui mcp --write --allow-production` | writes allowed | writes allowed, except destructive statements |

Reads always run in a read-only session. On SQL the database itself enforces read-only; a
MongoDB script that writes is refused before the write is sent. Destructive statements
(`DROP`, `TRUNCATE`, and `DELETE`/`UPDATE` without `WHERE`) never run on production
through MCP: run them from the TUI, which asks for confirmation. Each SQL call is one
statement in its own transaction: committed when it succeeds, rolled back on an error, a
timeout or a cancel.

On MongoDB connections `query` only reads too: a script that writes (`insertOne`,
`updateMany`, `drop` and the like, even inside `try`/`catch`) is refused before the write
reaches the server, with the code `read_only`. `execute` writes, as the table above says.
On production, destructive operations (`drop`, `dropDatabase`, `dropIndex`,
`renameCollection`, `deleteMany({})`, `updateMany({}, …)`, a `bulkWrite` with one of the
last two) are refused with `destructive`; administrative ones (a `runCommand` other than a
read, writes to `admin`, `config`, `local` or a `system.*` collection) are refused with
`rejected` on any connection. No question is ever asked. A refusal stops the script there.

On a replica set or a sharded cluster an `execute` script runs in one transaction, committed
at its end: an error that ends the script, the error of an operation in the transaction
(even one the script catches), a timeout or a cancel undoes what it wrote. A standalone
server has no transactions, and some operations cannot run in one (see
[Writing to MongoDB](cli.md#writing-to-mongodb), also for what changes in a transaction): what was
written outside the transaction, or committed before such an operation, stays. The answer of
a script that sent a write says which in `atomic`, and so does its error: `true` means every
write was in the transaction (in an error, nothing stayed), `false` that not all were (in an
error, something may have stayed, so check the data before running the script again). When
the server does not confirm a commit, the error says so and has no `atomic`: the writes may
have been applied.

When the client closes the connection, the server interrupts the calls still running, undoes
what they were writing in a transaction and exits. A script or a client of your own must keep
the input open until the answers arrive: a call sent right before closing it is answered as
interrupted.

Other options:

- `--group acme,globex` — the server sees only the connections of these
  [groups](#groups).
- `--connections sales,stock` — the server sees only these saved connections (names or
  ids; with `--group`, looked up inside those groups).
- `--max-rows N` — the most rows one call may ask for (default 1000). A call returns 200
  rows unless it asks for another `limit`; a result over 64 KiB is cut and says
  `"truncated": true`.
- `--timeout SECONDS` — the limit of each call, connecting included (default 30).

For example, writes outside production on two connections only:

```sh
claude mcp add databasetui -- databasetui mcp --write --connections sales,stock
```

## Groups

When your connections are in [groups](connections.md#groups), one per company or client,
you can register one server per group. `--group` isolates it: the agent sees only that
group's connections, and the others are neither listed nor found by name, whatever it
asks.

```sh
claude mcp add databasetui-acme -- databasetui mcp --group Acme
claude mcp add databasetui-globex -- databasetui mcp --group Globex
```

The restriction follows `connections.toml`: a connection you add to the group later is
seen, one you move out of it is not. A group that does not exist stops the server at start,
with exit code 2.

A server without `--group` sees every group. Each tool takes an optional `group`, and the
server tells the agent that groups are usually companies or clients, so a request such as
"in the Acme group, total this month's invoices on the production connection" reaches the
right connection even when another group has a connection with the same name.
`list_connections` returns each connection's `group`, and with `group` lists only that
group.

## Tools

| Tool | What it does |
|---|---|
| `list_connections` | the connections the server sees, with `"access": "read"` or `"write"` and `"language": "sql"` or `"mongodb-shell"` (what `query` takes) for each; `docker` names the container a connection follows (see [Docker containers](connections.md#docker-containers)) |
| `list_schemas` | the schemas of a connection (the databases, on MySQL, MariaDB and MongoDB) |
| `list_tables` | the tables and views of a schema, or a MongoDB database's collections (default: the connection's default schema) |
| `describe_table` | a table's columns, foreign keys in both directions and indexes; on MongoDB, a collection's fields and indexes |
| `query` | one read-only statement, or a MongoDB script, in `sql` or `script`; returns the columns and rows |
| `execute` | one statement, or a MongoDB script, that may write (only with `--write`), in `sql` or `script`; returns `rows_affected` |

Each tool takes `connection` (a saved connection's name, in any case, or its id), an
optional `group` (when two groups have a connection with that name) and an optional
`database`. Results are the JSON of the command line's `--format json`; errors
are `{"error": {"code", "message", "hint"}}` with the same codes. The server also tells the
agent how to use the tools and what this server allows.

## Passwords

The server finds a password as the command line does, without standard input (which is
the protocol):

1. `DATABASETUI_PASSWORD_<NAME>`, where `<NAME>` is the connection's name in upper case,
   with every run of other characters than `A-Z` and `0-9` as `_` ("Sales Prod" becomes
   `DATABASETUI_PASSWORD_SALES_PROD`). For a connection in a group,
   `DATABASETUI_PASSWORD_<GROUP>_<NAME>` comes first (`DATABASETUI_PASSWORD_ACME_SALES_PROD`);
   the plain one still works while it names only one of the connections the server sees.
2. The OS keyring, as the TUI saved it.

On your own machine, the keyring is enough: connect once in the TUI with "save password"
and the server finds it. Elsewhere, set the variable in the server's `env` in the client's
configuration (`claude mcp add databasetui -e DATABASETUI_PASSWORD_SALES=... -- databasetui
mcp`, `env = { ... }` in Codex's TOML, `"env": { ... }` in JSON). That file then holds the
password in plain text, so prefer the keyring where there is one.

SSH tunnels work as in the command line: with `ssh-agent` or a key without a passphrase,
and a host already in `known_hosts`. The server asks no questions.

## History

`query` and `execute` runs go to the TUI's [Output](output-history.md), marked `[MCP]`.
SQL statements refused by the rules never reach the database and are not recorded. A
MongoDB script is refused only when it gets to the operation, so it is recorded, as failed.

## Keep in mind

On MongoDB, `query` and `execute` take a mongosh-style script, as `script` or `sql`: its
statements run in order, and the result is the last one's, with what `print` wrote in a
`log` array. Each call starts with a fresh JavaScript context on the connection's database,
so a variable or a `use` does not carry over to the next call. A reply's `log` keeps its
first lines up to 16 KiB, then a line saying it was cut (in an error, the "Write operations
completed before the error…" line may still follow that one). Documents come back as relaxed
Extended JSON (`{"$oid": ...}`, `{"$date": ...}`), with their fields in the document's
order. `describe_table` takes the whole collection name (`a.b` is the collection `a.b`,
never `b` in a database `a`); the database goes in `schema` or `database`. To see how the
server runs a query, the script can end with `cursor.explain()` (see
[EXPLAIN](explain.md#mongodb)). A `SELECT` runs too, translated to the shell's JavaScript (see
[SQL on MongoDB](mongodb-sql.md)).

The permissions stop an agent from writing where you did not allow it, and a password
kept in the keyring or in the client's configuration stays out of the agent's
conversation. But an agent that also has a shell can read your files and environment.
For real isolation, give the agent's connections a database user with only the rights it
needs, such as `SELECT`.
