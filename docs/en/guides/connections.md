---
title: Connections
description: Connect to SQLite, PostgreSQL, MySQL, MariaDB and MongoDB.
---

Add, edit and test connections in the Databases panel, choose how passwords are kept, pick a database per tab, and see how values, versions and cancelling work on each database.

![Managing connections](../../media/connections.gif)

In the Databases panel, `a` opens the connection form, `e` edits the selected connection
and `d` deletes it. In the form, `Tab` / `↓` and `Shift+Tab` / `↑` move between fields,
`Space` or `←` / `→` change a choice, `Enter` saves, `Ctrl+T` tests the connection and
`Esc` closes the form.

| Field | Meaning |
|---|---|
| Origin | `✎ manual` or `🐳 docker`; only shown when Docker runs a database container, or the connection already follows one; see [Docker containers](#docker-containers) |
| Container | With origin `docker`: the container the connection follows; `Enter` picks another |
| Name | The name shown in the tree and on the tabs |
| Group | Optional: the folder the connection goes in, such as the company or client it is for; see below |
| Type | `sqlite`, `postgres`, `mysql`, `mariadb` or `mongodb` (see the [MongoDB](mongodb.md) guide); changing it suggests the default port (5432, 3306 or 27017) unless you typed one |
| Path | SQLite only: the database file |
| Host, Port, User | Where and as whom to connect |
| Password | Typed masked (`•`). When editing, leave it empty to keep the saved password |
| Password mode | `keyring` (default), `ask` or `none`; see below |
| Database | The database to open (PostgreSQL) or the default schema (MySQL, MariaDB); empty means the server's default. On MongoDB, where `db` starts; empty means `test` |
| TLS | `disable`; `prefer` (default: TLS when the server offers it, plain otherwise); `require` (TLS, the certificate is not checked); `verify-ca` (the certificate must be signed by a trusted CA); `verify-full` (also the host name) |
| CA | Only with `verify-ca` / `verify-full`: a PEM file trusted in addition to the system's roots |
| SSH tunnel | Network engines: `off` (default) or `on`; see [SSH tunnels](ssh-tunnels.md) |
| SSH host, SSH user, SSH port, SSH key | With the tunnel on: an `ssh_config` alias or a host name, and optional overrides of what `~/.ssh/config` says |
| SSH secrets | `keyring` (default), `ask` or `none`: where SSH passwords and key passphrases are kept |
| Production | Marks the connection as production (see [Production connections](production-safety.md#production-connections)) |
| Transactions | `default` (manual on production connections, autocommit otherwise), `auto` or `manual`; a standalone MongoDB server is always in autocommit (see [Transactions](transactions.md#mongodb)) |

## Groups

Give connections a Group to sort them into folders, one per company, client or project. In
the Databases tree, each group is a folder: the groups come first, in alphabetical order,
then the connections without a group, in the order they were saved. A folder opens and
closes like any other node of the tree, and filtering the tree also finds the connections
inside closed folders. Choose connection (`F6`) lists the connections under their group's
name, and opening a connection opens its folder.

In the form, `→` in the Group field completes the group that already exists and starts with what you typed, with
its saved spelling. `a` on a folder, or on a connection inside one, opens the form with that
group filled in. Groups ignore case and the spaces around them: `acme` and `Acme ` are one
folder, named as the first connection of the group in the file spells it. An empty Group
leaves the connection outside any folder. Groups have one level: there are no folders inside
folders.

In `connections.toml` the group is a `group` key of the connection (see
[connections.toml](../reference/config.md#connectionstoml)). The
[command line](cli.md#groups) and the [MCP server](mcp.md#groups) use groups too.

## Docker containers

When Docker runs a PostgreSQL, MySQL, MariaDB or MongoDB container on this machine, the
form starts with an Origin row: `✎ manual` or `🐳 docker`. Choosing `docker` lists the
containers, the running ones (`●`) first, then the stopped ones (`○`): the engine, the
Compose project and service (`shop · db`) or the container's name, the image, and the
address it publishes. `↑` / `↓` move, `Enter` (or a click) picks one, `Esc` goes back to
the form.

Picking a container fills in Type, Host, Port, User, Password, Database and, when it is
empty, Name. User, password and database come from the container's environment
(`POSTGRES_USER`, `MYSQL_PASSWORD`, `MARIADB_DATABASE`, `MONGO_INITDB_ROOT_USERNAME`…; without a user of its own, a MySQL
or MariaDB container gets `root` with its root password), and each such field says where
its value came from in grey (`from POSTGRES_USER`). Variables ending in `_FILE` are not
read: type that password yourself. The password is then kept as the Password mode says,
like any other.

The connection remembers the container: its Compose project and service, or the
container's name outside Compose. Every time it connects (in the TUI, Test connection, the
CLI, the MCP server, exports), databasetui asks Docker again for the address the container
publishes, so a port that changes on every `docker compose up` keeps working. The saved Host
and Port are only a fallback, used when Docker cannot be asked; a connection that then fails
says so. When Docker publishes on all addresses (`0.0.0.0`), the saved Host is used, so a
remote Docker host works when you type its name in Host. A Compose service scaled to several
containers connects to the first one that runs.

- A container that runs without publishing its database port is shown in grey and cannot be
  picked: publish the port (`ports:` in the compose file).
- A stopped container can be picked; connecting to it says it is not running. databasetui
  never starts, stops or creates containers.
- Choosing `✎ manual` drops the link and keeps the values. A connection that follows a
  container cannot also use an SSH tunnel, and Type offers only the network engines.
- The Databases tree, Choose connection (`F6`) and the editor's header mark these
  connections with `🐳` (with the `none` icon set, nothing).

databasetui runs the `docker` command (`docker ps` and `docker inspect`), so it works with
Docker Desktop, OrbStack, Colima and Docker contexts. Set `DATABASETUI_DOCKER` to run another
program, such as `podman`. Docker gets 3 seconds to answer; when it is not installed, not
running or too slow, the form simply has no Origin row. In `connections.toml` the link is a
`[connection.docker]` sub-table (see [connections.toml](../reference/config.md#connectionstoml)).

## Test connection

Test connection (`Ctrl+T`) connects in the background without saving and shows
`OK — {product} {version}` or the error under the fields; `Esc` stops a test in progress
and keeps the form. Connecting never blocks the interface and gives up after
`connect_timeout_secs` (10 seconds by default, see [Configuration](../reference/config.md));
`F9` on a tab that is still connecting gives up at once.

## Passwords

databasetui never writes a password to a file, a log, the history or a
message. With `keyring`, the password is saved in the system keyring (the Secret
Service on Linux, such as GNOME Keyring or KWallet; the Keychain on macOS) under the
service `databasetui`: the one typed in the form when you save it, and one typed in the
password dialog once it has worked. With `ask`, it is asked for the first
time a connection needs it and kept in memory until you quit. With `none`, no password
is sent (trust or peer authentication); databasetui ignores `PGPASSWORD`, `.pgpass` and the
other `PG*` variables, so a connection only uses what is saved in it. When a password is
missing or the server rejects it, a dialog asks for it (with the server's message) and
the action that needed the connection (run, expand the tree, export, test) goes on;
`Esc` gives up. Deleting a connection deletes its password, and changing its Type drops
the saved one (it belongs to another account).

When there is no usable keyring (no Secret Service running, an error, or no answer within
5 seconds, for example while it waits to be unlocked), databasetui says so once per run and
keeps passwords in memory only: they are asked for again the next time you start it.

## Databases and tabs

A PostgreSQL connection lists every database of the server that
accepts connections (templates are left out) under its node, the default one marked with
`*`; each expanded database opens its own connection for the metadata. MySQL and MariaDB
list their schemas directly, like SQLite, and MongoDB lists its databases. `F6` chooses the tab's connection and then its
database (the list loads in the background, with the default database selected). The tab
label reads `[connection/database] title`. Choosing another database opens a new session
on PostgreSQL and runs `USE` on MySQL and MariaDB; on MongoDB the tab keeps its session and its
variables. A `USE` (on MongoDB, `use`) you run yourself updates the label too. Files and the session remember each tab's database.

To start a console on a connection without going through `F6`, select it in the Databases
panel and press `n`: a new console opens on that connection and takes the focus. On a
database, schema, table or collection row the console uses that row's database (on MySQL
and MariaDB, the schema is the database); on the connection's own row, the connection's
configured database (on PostgreSQL without one, the user name, as when connecting; on
MongoDB without one, `test`, as in mongosh). On a MongoDB connection the console takes
mongosh-style JavaScript and [SELECT](mongodb-sql.md), like any tab there. The `❯` button on the
panel's top border does the same.

## Server versions

Older servers than PostgreSQL 13, MySQL 8.0, MariaDB 10.6 and MongoDB 6.0 get a
warning in the status bar once per connection and run, and databasetui still connects. A
MariaDB server saved as `mysql` (or the other way round) is used as what it really is,
with a warning.

## Values

Statements you type run through the text protocol, so every column arrives as
text and is shown by its type: integers, floats and decimals (an integer too large for 64
bits, such as a big `BIGINT UNSIGNED`, becomes a decimal), booleans (PostgreSQL only;
MySQL's `TINYINT(1)` stays a number, as the server says), bytes, JSON, UUIDs, dates and
times as the server writes them. Types databasetui does not know (enums, arrays, geometry,
extensions) show as text and never make a query fail. MySQL and MariaDB sessions keep the
server's `sql_mode` and time zone, as the official client does.

## Cancelling

`F9` sends the database's own cancel on a short extra connection (`pg_cancel_backend` on
PostgreSQL, `KILL QUERY` on MySQL and MariaDB) or, on MongoDB, asks the server to kill the
operation (`killOp`), once per press; if the statement has not stopped after 5 seconds,
press it again. databasetui waits for a cancel to finish before it starts anything else on
that connection, so a late cancel never hits the next statement; if the extra connection
does not answer in 5 seconds, it closes the tab's connection instead (the next run
reconnects). A failed cancel request is shown in the status bar and the query goes on.

On MongoDB, what the script wrote before the cancel stays unless it was in a transaction, and
the message says how many write operations that is (see [Writing](mongodb.md#writing)). In a
transaction, cancelling a statement that wrote leaves nothing to commit (see
[Transactions](transactions.md#mongodb)).

A new run in a tab whose result still has rows to fetch first cancels that result on the
server. Inside a PostgreSQL transaction, where a cancel would abort the whole transaction,
databasetui reads and discards the remaining rows instead (`Discarding the result…`); `F9`
then asks before cancelling anyway. A new run while a statement of an open transaction is
still running asks too, except on MySQL and MariaDB: cancelling it aborts the transaction on
PostgreSQL, and on SQLite interrupting a write rolls the whole transaction back. A running
`Ctrl+E` or `Alt+E` does not ask: cancelling it goes back to its savepoint only (SQLite's
plan writes nothing), and the transaction stays open. If a cancel cannot reach the server
within 5 seconds, the tab's connection is closed and an open transaction is lost, for a plan
as for a query.

If the connection drops (the server restarted, the network failed), the tab is free
again, the message says when an open transaction was lost, and the next run reconnects.
