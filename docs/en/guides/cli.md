---
title: Command line and AI agents
description: List connections, explore tables and run SQL from the shell or an AI agent, read-only by default.
---

The same `databasetui` binary works as a command-line tool, curl-style: it lists the
saved connections, explores schemas and tables, and runs one SQL statement, printing the
result in the terminal. Without arguments it still opens the TUI. The CLI is made for
scripts and for AI agents with a terminal (Claude Code, Codex, Grok CLI and others): an
agent reads `databasetui --help` and knows how to use your databases. It is read-only
unless you allow writes.

## Commands

```sh
databasetui connections                      # the saved connections
databasetui schemas  -c sales                # schemas (databases on MySQL/MariaDB/MongoDB)
databasetui tables   -c sales [schema]       # tables and views
databasetui describe -c sales public.orders  # columns, keys, indexes
databasetui query    -c sales "select * from orders where id = 42"
databasetui query    -c sales --file report.sql
echo "select 1" | databasetui query -c sales -
databasetui <command> --help
```

`-c` takes a saved connection by name (in any case) or by id; `-d` picks another
database of that connection. `query` runs exactly one statement; send several in
separate calls.

On a MongoDB connection, `query` takes a mongosh-style script instead: its statements run
in order, and the result is the last one's; what `print` wrote comes back as the `log`.
Each call starts with a fresh JavaScript context, so a variable or a `use` does not carry
over to the next one. `schemas` lists the databases, `tables` the collections, and
`describe` a collection's fields and indexes: it takes the whole collection name (`a.b`
is the collection `a.b`, never `b` in a database `a`), and `-d` picks the database.
A `SELECT` runs too, translated to the shell's JavaScript (see
[SQL on MongoDB](mongodb-sql.md)).

```sh
databasetui query -c events -d shop "
const paid = {status: 'paid'}
print('paid orders:', db.orders.countDocuments(paid))
db.orders.find(paid, {total: 1}).sort({_id: -1}).limit(2)"
```

```json
{
  "columns": [{"name": "_id", "type": "objectId"}, {"name": "total", "type": "double"}],
  "rows": [
    {"_id": {"$oid": "65a1b2c3d4e5f60718293a4b"}, "total": 120.5},
    {"_id": {"$oid": "65a1b2c3d4e5f60718293a4a"}, "total": 89.9}
  ],
  "row_count": 2,
  "truncated": false,
  "rows_affected": null,
  "elapsed_ms": 18,
  "log": ["paid orders: 1532"]
}
```

## Access rules

| Command | Normal connection | Production connection |
|---|---|---|
| no flag | read-only: queries only, and the session itself is read-only, so the database refuses writes too | the same |
| `--write` | writes allowed | refused: add `--allow-production` |
| `--write --allow-production` | writes allowed | writes allowed, except destructive statements |

Destructive statements are the ones the TUI asks about on production: `DROP`, `TRUNCATE`,
and `DELETE`/`UPDATE` without `WHERE`. The CLI has nobody to ask, so on production it
refuses them; run them from the TUI. Each SQL `query` runs in its own transaction: committed
when it succeeds, rolled back on an error, a timeout or `Ctrl+C`. Transaction control
(`BEGIN`, `COMMIT`), statements that cannot run in a transaction (such as `CREATE INDEX
CONCURRENTLY` or `VACUUM`) and session settings are refused. On MySQL and MariaDB, DDL
commits by itself; it runs with `--write`, and the output says it could not be rolled
back.

### Writing to MongoDB

The same flags rule MongoDB connections. Without `--write`, a script that writes
(`insertOne`, `updateMany`, `drop` and the like, even inside `try`/`catch`) is refused
before the write reaches the server, with the code `read_only`; on a production connection,
`--write` alone ends in `production`. With the flags:

| Operation | Normal connection, `--write` | Production, `--write --allow-production` |
|---|---|---|
| inserts, updates, replacements, deletes, `createCollection`, `createView`, `createIndex`, `$out`, `$merge` | allowed | allowed |
| destructive: `drop`, `dropDatabase`, `dropIndex`, `renameCollection`, `deleteMany({})`, `updateMany({}, …)`, a `bulkWrite` with one of the last two | allowed | refused: `destructive` |
| administrative: any `runCommand` or `adminCommand` that is not a read, and writes to `admin`, `config`, `local` or a `system.*` collection | refused: `rejected` | refused: `rejected` |

A refusal ends with exit code 3 and stops the script there.

```sh
databasetui query -c events -d shop --write '
db.orders.updateOne({_id: 1}, {$set: {status: "paid"}})
db.audit.insertOne({order: 1, at: new Date()})'
```

Put the script in single quotes: inside double quotes the shell would expand `$set`.

On a replica set or a sharded cluster the whole script runs in one transaction, committed at
its end: an error, a timeout or `Ctrl+C` undoes what it wrote. The server limits how long a
transaction lasts (60 seconds unless configured otherwise). A command killed by any other
signal leaves its transaction open until that limit; nothing of it is kept. Some things run
without one:

- every write on a standalone server, which has no transactions;
- `createCollection`, `createView`, `createIndex`, `createIndexes`, `drop`, `dropIndex`,
  `dropIndexes`, `dropDatabase`, `renameCollection`, `$out` and `$merge`;
- writes to capped and time-series collections.

What the script wrote before one of these is committed first, so a script that mixes them
with inserts is no longer all or nothing. In the transaction:

- Any operation that fails ends it for good, even when the script catches the error: what
  comes after fails too, and nothing it wrote stays. To go on after a duplicate key, look
  for the document first. An error in an argument, or in an operation outside the
  transaction (a `dropIndex` of an index that is not there), ends nothing.
- `estimatedDocumentCount`, `getIndexes`, `stats`, `runCommand`, `db.aggregate`, stages such
  as `$unionWith` or `$collStats`, and `distinct` on a sharded cluster read outside it, and
  may not see what the script has just written.
- A cursor does not go on past a commit in the middle: before a `drop`, read it whole with
  `toArray()`.
- A `writeConcern` on an operation fails; the one in the connection's options is used for
  the commit. One the server cannot meet (`w=3` on a set of two) ends as a commit without an
  answer, below.
- `readConcernLevel=linearizable` or `available` in the connection's options makes a script
  with `--write` fail at the first operation that would go in the transaction, a read
  included, since transactions do not take them. What runs outside it (`createIndex`,
  `drop`) still runs.

A script that tried to write says which in
`atomic`:

```json
{
  "columns": [],
  "rows": [],
  "row_count": 0,
  "truncated": false,
  "rows_affected": 1,
  "atomic": false,
  "elapsed_ms": 9,
  "log": ["{\n  \"acknowledged\": true,\n  \"insertedId\": null,\n  \"matchedCount\": 1,\n  \"modifiedCount\": 1,\n  \"upsertedCount\": 0\n}"]
}
```

`true` means everything ran in the transaction. In an error, `true` means nothing stayed
and `false` that something may have:

```json
{"error": {"code": "database", "message": "…E11000 duplicate key…", "log": ["…", "Write operations completed before the error: 1. What they wrote stays."], "atomic": false}}
```

The count is of whole operations. When an `updateMany`, a `deleteMany`, an `$out` or a
`$merge` fails outside a transaction and the script ends in an error, the `log` ends with one
more line:
`The operation that failed may have changed some documents before the error.`

`atomic` is absent when the script sent no write, when a commit got no answer (the message
then says the writes may have been applied) and on SQL. In the other formats, `false` is a
note: below the result in `table`, on stderr in the rest, so a pipe gets only the data. An
error whose `atomic` is `true` is followed by `Nothing the script wrote was kept.` One whose
`atomic` is `false` is followed by `Some of what the script wrote before the error may have
stayed.`, but only when something may have: a script whose only write failed before it
changed anything gets no such line.

To see how the server runs a query, end the script with `cursor.explain()` (see
[EXPLAIN](explain.md#mongodb)). It reads, so it needs no `--write`. With `--write`, do not put
it after an `aggregate` with `$out` or `$merge`: the pipeline writes first, `explain` then ends
in an error, and `atomic` is `false` because what it wrote stays.

Every `query` that reaches the database is recorded in the TUI's Output, marked `[CLI]`.

## Connections and passwords

Saved connections come from `connections.toml` in the config folder (see
[Files and data](../reference/files-and-data.md)). The file holds no passwords, so you
can copy it to a server or CI and point `DATABASETUI_HOME` at its folder. For a
connection that is not saved, use `--url`:

```sh
databasetui query --url postgres://app@db.internal:5432/sales "select 1"
databasetui query --url "mysql://app@10.0.0.5/shop?ssl-mode=require" "select 1"
databasetui tables --url sqlite:./demo.db
databasetui query --url mongodb://app@mongo.internal/shop "db.orders.countDocuments()"
databasetui tables --url mongodb+srv://app@cluster0.example.net/shop
```

A `--url` connection counts as production unless you add `--not-production`. A password
inside the URL is refused: it would show in the process list and the shell history.

A `mongodb://` URL takes one host, on port 27017 unless it says another; an address with
several hosts is refused (give one host, or a `mongodb+srv://` address). Without a user
(`mongodb://mongo.internal/shop`) no password is used; with one, the password comes from
the places below, as for the other databases. Options such as `authSource`,
`replicaSet`, `tls` and `tlsCAFile` are read from the URL, and without a database in it
the session starts in `test`.

The password never goes on the command line. The CLI takes the first of:

1. `--password-stdin`: the first line of standard input
   (`printf '%s\n' "$PASS" | databasetui query -c sales --password-stdin "..."`).
2. `DATABASETUI_PASSWORD_<NAME>`: `<NAME>` is the connection name in upper case, with every
   run of characters other than `A-Z` and `0-9` written as `_` ("Sales Prod" gives
   `DATABASETUI_PASSWORD_SALES_PROD`). For a connection in a [group](#groups),
   `DATABASETUI_PASSWORD_<GROUP>_<NAME>` comes first ("Sales Prod" in the group Acme gives
   `DATABASETUI_PASSWORD_ACME_SALES_PROD`), and the plain variable still works while only
   one connection has that name. For `--url` connections, `DATABASETUI_PASSWORD`.
3. The OS keyring, where the TUI saved it (on your own machine this needs no setup).

When no password is found, the error names the variable to set. In CI:

```yaml
- run: databasetui query -c reports -f csv --file monthly.sql > monthly.csv
  env:
    DATABASETUI_HOME: ./ci/databasetui
    DATABASETUI_PASSWORD_REPORTS: ${{ secrets.REPORTS_DB_PASSWORD }}
```

SSH tunnels work when nothing has to be asked: a key in `ssh-agent` or without a
passphrase, and a host already in `known_hosts` (or `StrictHostKeyChecking accept-new`).

A connection that follows a Docker container (see
[Docker containers](connections.md#docker-containers)) asks Docker for the container's
address on every command. `connections` shows the container in a `docker` column
(`project/service`, the container's name, or `null` in JSON). A container that is missing,
stopped or does not publish its port is an error with the code `docker`.

### Groups

Saved connections can be in a group, such as a company or client (see
[Connections](connections.md#groups)). `--group` narrows a command to one group, in any
case:

```sh
databasetui connections --group acme
databasetui query -c production --group Acme "select count(*) from invoices"
```

`connections` lists the groups in a `group` column (`null` in JSON for a connection without
one). When two groups each have a connection with the same name, `-c` alone is a usage
error that names them, and `--group` (or the connection's id) picks one. A group that does
not exist is an error too. `--group` applies only to saved connections, not to `--url`.

`--group` is a filter for the command you type, not a barrier: to keep an AI agent inside
one group, start the [MCP server](mcp.md#groups) with `--group`.

## Output formats

`-f`/`--format` takes `table`, `json`, `jsonl`, `csv`, `tsv`, `markdown`, `sql` and `html`
(the last two for `query` only). Without it, the output is an aligned table on a terminal
and JSON when another program reads it, which is the case for an agent. `query` in JSON:

```json
{
  "columns": [{"name": "id", "type": "int4"}],
  "rows": [{"id": 1}],
  "row_count": 1,
  "truncated": false,
  "rows_affected": null,
  "elapsed_ms": 12
}
```

`--limit` caps the rows (default 200, `0` for no limit) so a `select *` on a big table
does not flood an agent; a cut result says so (`"truncated": true`, or a line on stderr
for the file formats). `--timeout` limits connecting plus running (default 30 seconds).

On MongoDB, `json` and `jsonl` write each document as relaxed Extended JSON
(`{"$oid": ...}`, `{"$date": ...}`, `{"$numberDecimal": ...}`), with its fields in the
document's order and without the fields it lacks; the other formats write the grid's text.
What the script printed goes in a `log` array after `elapsed_ms` in `json` (always there
on MongoDB, maybe empty; never on SQL), in a first `{"log": [...]}` line in `jsonl` when
there is something, above the grid in `table`, and on stderr in the other formats.

## Errors and exit codes

| Code | Meaning |
|---|---|
| 0 | success, also for an empty result |
| 1 | database, connection, SSH, Docker or password error |
| 2 | usage error |
| 3 | refused by the access rules |
| 4 | timed out |
| 130 | interrupted with `Ctrl+C` |

In JSON the error goes to standard output, so an agent always reads valid JSON:

```json
{"error": {"code": "read_only", "message": "This statement writes, and the CLI is read-only by default.", "hint": "Run it again with --write to allow writes."}}
```

The codes are `usage`, `read_only`, `production`, `destructive`, `rejected`,
`connection`, `password_required`, `ssh`, `docker`, `database`, `timeout` and `interrupted`. In the
other formats the message and the hint go to stderr.

When a MongoDB script fails, what it printed before the error comes in a `log` array inside
`error` (only when there is something), or on stderr before the message in the other
formats. When the error has a position, the message gives its line and column in the
whole script.

## Using it from an AI agent

An agent with a terminal needs only to know the tool exists. Add this to your project's
`CLAUDE.md`, `AGENTS.md` or equivalent:

```markdown
## Databases
Use the `databasetui` CLI to look at the databases (run `databasetui --help` first).
List them with `databasetui connections`, explore with `tables` and `describe`, and
query with `databasetui query -c <name> "<sql>"`. It is read-only; do not use --write
unless I ask for a change. On MongoDB connections, `query` takes a mongosh-style script.
```

If the agent's app supports MCP, the [MCP server](mcp.md) is the stronger choice: there
you set the permissions in the app's configuration, and writes are a tool of their own
that the app asks you about.

Keep in mind what the flags protect against: they stop writes by accident, not an agent
that decides to pass `--write`. A password in an environment variable stays out of the
command line, but an agent with a shell can still read the variable. For real isolation,
give the agent's connection a database user that may only `SELECT`.
