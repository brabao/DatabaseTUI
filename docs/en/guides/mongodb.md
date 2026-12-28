---
title: MongoDB
description: Connect to MongoDB, run mongosh-style scripts, read documents as a grid or as text, write in transactions, read query plans, and do the same from the command line and MCP.
---

A MongoDB connection speaks the JavaScript of the MongoDB shell: you type
`db.orders.find({status: "paid"})` as you would in mongosh, and the documents come back in
the result grid. A `SELECT` in SQL works too (see [SQL on MongoDB](mongodb-sql.md)). This page
covers connecting, the editor, results, writing, transactions, query plans, the AI agent, what
is allowed to run, and the command line and MCP server. MongoDB 6.0 or newer.

![A MongoDB connection: a collection's fields and indexes in the tree, a find completed and run into the grid, the documents as text, and a count from the command line](../../media/mongodb.gif)

## Connect

In the Databases panel, `a` opens the connection form; pick `mongodb` as the Type (the port
becomes 27017). The quickest way in is the Paste URI field: paste a `mongodb://` or
`mongodb+srv://` address and it fills Host, Port, User, Database, SRV, Auth source, Replica
set, TLS and the other Options. A password inside the URI goes to the keyring, or is asked
for, as the Password mode says; it is never written to `connections.toml`. An option that
holds a secret, or an authentication other than SCRAM, is refused. Of an address with
several hosts the form keeps the first, and the driver finds the other members from it.

- **Atlas and other `mongodb+srv://` addresses:** SRV is on, and the driver looks up the
  members and options of the cluster in DNS. User and Auth source come from the URI.
- **Database:** where the shell's `db` starts. Empty means `test`, as in mongosh; `use` in a
  tab or `F6` picks another.
- **TLS:** `default` follows MongoDB's own rule (TLS with SRV, none without); `disable`,
  `require` and `verify-full` work as in the [Connections](connections.md) guide, and the
  system's certificates are trusted, plus a CA file of your own. There is no `verify-ca`:
  the host name is always checked.
- **SSH tunnels** work as for the other databases (see [SSH tunnels](ssh-tunnels.md)), and
  the server's certificate is still checked by its name through the tunnel. An SRV address
  does not go through a tunnel: turn SRV off and use one member's host.
- **Docker:** a MongoDB container is in the Origin list like the others (see
  [Docker containers](connections.md#docker-containers)); its root user comes from
  `MONGO_INITDB_ROOT_USERNAME`, with `admin` as the Auth source.

`Ctrl+T` tests the connection. A server older than 6.0 gets a warning, and databasetui still
connects.

## The editor

A tab on a MongoDB connection takes mongosh-style JavaScript. `F5` runs the statement under
the cursor, or the selection; a statement ends at a `;` or at the end of a line that is
complete (a line that ends in `.`, `,` or an operator, or a next line that starts with `.`,
goes on). Variables live as long as the tab: a `const` defined in one run is there for the
next, and running the same declaration again works.

```js
use shop
const since = ISODate("2026-01-01")
db.orders.find({status: "paid", at: {$gte: since}}).sort({at: -1}).limit(20)
```

- **SQL:** a statement that starts with `SELECT` is translated and runs. It ends at a `;` or a
  blank line, and "Show generated JavaScript" in the command palette shows what it becomes (see
  [SQL on MongoDB](mongodb-sql.md)).
- **Shell commands:** `use <database>`, `show dbs` (or `show databases`), and `show
  collections` (or `show tables`).
- **Current database:** `use shop` moves the tab to `shop`, and so does a script that runs
  `db = db.getSiblingDB("shop")`.
- **Output:** `print` and `printjson` write above the result, and in the text view.
- **Promises:** an error in an `async` function nobody waits for ends the script too. A
  `catch` counts only when it is attached in the statement that made the promise.
- **Database:** `getCollection`, `getCollectionNames`, `getCollectionInfos`, `getSiblingDB`,
  `getName`, `aggregate`, `stats`, `createCollection`, `createView`, `dropDatabase`,
  `runCommand` and `adminCommand`.
- **Collection, reading:** `find`, `findOne`, `aggregate`, `countDocuments`,
  `estimatedDocumentCount`, `count`, `distinct`, `getIndexes`, `stats`, `getName` and
  `getFullName`.
- **Collection, writing:** `insertOne`, `insertMany`, `updateOne`, `updateMany`,
  `replaceOne`, `deleteOne`, `deleteMany`, `findOneAndUpdate`, `findOneAndReplace`,
  `findOneAndDelete`, `bulkWrite`, `createIndex`, `createIndexes`, `dropIndex`,
  `dropIndexes`, `drop` and `renameCollection` (see [Writing](#writing)).
- **Cursors:** `sort`, `limit`, `skip`, `project`, `batchSize`, `hint`, `maxTimeMS`,
  `toArray`, `forEach`, `map`, `hasNext`, `next`, `count`, `explain` and `pretty`.
- **Values:** `ObjectId`, `ISODate`, `NumberInt`, `NumberLong`, `NumberDecimal`, `UUID`,
  `BinData`, `Timestamp`, `MinKey` and `MaxKey`.

The methods take the arguments of the [MongoDB
manual](https://www.mongodb.com/docs/manual/reference/method/). Calling a name that is not a
method gives an error with the list of the real ones. Autocomplete suggests databases,
collections and methods and, inside the arguments, the fields of the collection and the `$`
operators (see [Autocomplete](autocomplete-snippets.md#mongodb)). `F9` cancels a running
statement, a loop that never ends included: the engine stops, and databasetui asks the
server to kill the operation (`killOp`). A script that passes the memory or stack limit
fails and the tab goes on (see [Settings](#settings)).

## Results

A statement that ends in a cursor, a document or an array of documents fills the grid: one
column per top-level key, `_id` first, a key first seen in a later batch added as a new
column. A document without a field shows that cell empty and dim, which is not `null`
(`NULL`). Dates show in ISO 8601, UTC; an ObjectId as `ObjectId("…")`; nested documents and
arrays as compact JSON, opened indented by the value viewer. Any other value is one `result`
column, and a statement that only prints opens in text. So do the reply of a write and a
statement that fails after printing something, with the error at the end.

`t` in the Result panel switches between the grid and the text view: what the statement
printed, then each loaded document in relaxed Extended JSON, indented (see
[Results](results.md)). Copying or exporting as JSON or JSON Lines writes the documents in
relaxed Extended JSON (`{"$oid": …}`, `{"$date": …}`), in the order of their keys and
without the fields they lack; the other formats write the grid's text.

## Writing

The write methods take what they take in mongosh and answer the same reply, shown as text.
What is not such a reply shows in the grid: the document of `findOneAnd…`, the name
`createIndex` returns and the `true` or `false` of `drop`. The summary counts the documents
written.

```js
db.orders.updateMany({status: "new", at: {$lt: ISODate("2026-01-01")}}, {$set: {status: "old"}})
db.orders.createIndex({status: 1, at: -1})
```

In autocommit each operation is saved on its own, as in mongosh. In manual mode, which is
where production connections start, what you write waits in a transaction (see
[Transactions](#transactions)). The command line and MCP run the whole script in a transaction
where the server has them (see [Command line and MCP](#command-line-and-mcp)).

- **Cancelling and errors:** outside a transaction, what was already written stays, and
  databasetui says how many operations had completed: `Cancelled. Write operations
  completed: 3; what they wrote stays.` When one was still running, it may have been
  applied, and the message says that too. A failed statement says the same before its error.
  An `updateMany` that stops at a duplicate key has changed the documents before it, and how
  many is not known: when an `updateMany`, a `deleteMany` (in a `bulkWrite` too), an `$out`
  or a `$merge` fails and the statement ends in an error, one more line says `The operation
  that failed may have changed some documents before the error.` In the
  [Output](output-history.md), the entry of a script that left something behind starts with
  `partial:`.
- **`bulkWrite`** checks all its items before it sends the first one, then sends them one by
  one. In order, it stops at the first error, a failed write concern included. With
  `{ordered: false}` it runs the others and reports only the first error, with how many
  completed: `(operations completed: 2 of 4)`. In a transaction it stops at the first error
  too, and nothing of it stays.
- **`undefined` in the filter** of a write is an error, since it is most likely a mistyped
  name, and as `null` it would match every document without the field.
- **An unknown option** of a read or of a write to documents is an error that lists the ones
  the method takes, so a mistyped `limt` does not read the whole collection. The options of
  `createIndex`, `createCollection` and `createView` go to the server, which checks them. A
  write with `w: 0` is refused, as the server would not answer.
- **16 MB** is the most the arguments of one call may add up to: split a large `insertMany`.

## Transactions

On a replica set or a sharded cluster, "Toggle autocommit/manual" in the command palette puts
the tab in manual mode; a production connection starts in it. The first write then opens a
transaction, `F7` commits it and `F8` rolls it back.

The server ends a transaction about 60 seconds after it opens, and there are no savepoints:
an operation that fails in it loses all of it. A `createIndex`, a `drop` or an `$out` does not
fit in one and first commits what is there, which a production connection asks about before.
A standalone server has no transactions, and saves
each write at once. All the rules are in [Transactions](transactions.md#mongodb).

## Query plans

`Ctrl+E` shows the plan of the `find` or `aggregate` the statement ends with, or of a `SELECT`,
and `Alt+E` also measures it. Nothing is written, so neither asks anything. In a script,
`cursor.explain()` returns the plan as a document. See [EXPLAIN](explain.md#mongodb).

## AI agent

The [AI tab](ai-agent.md) works on MongoDB connections: ask in plain language and the agent
explores the collections and runs shell scripts for you. In Read-only mode it only reads, on
any server. In Free mode what it writes waits for your `F7` or `F8`, which needs a replica set
or a sharded cluster. See [The agent on MongoDB](ai-agent.md#mongodb).

## Safety

Every call that reaches the server is classified before anything is sent:

| Class | Examples |
|---|---|
| Read | `find`, `aggregate` without `$out`/`$merge`, `countDocuments`, `distinct`, `getIndexes`, `stats`, and `runCommand` of a read command (`ping`, `dbStats`, `collStats`, `listCollections`, `find`…) |
| Write | `insertOne`, `insertMany`, `updateOne`, `replaceOne`, `deleteOne`, `updateMany` and `deleteMany` with a filter, `findOneAnd…`, `bulkWrite`, `aggregate` with `$out`/`$merge`, `createIndex`, `createCollection`, `createView` |
| Destructive | `drop`, `dropDatabase`, `dropIndex`, `renameCollection`, `deleteMany({})`, `updateMany({}, …)`, a `bulkWrite` with one of the last two |
| Administrative | any other `runCommand` or `adminCommand` (users, roles, server settings, `killOp`), and any write to `admin`, `config`, `local` or a `system.*` collection |

What happens then depends on where it runs:

| Class | TUI | TUI, production | `--write` | Production, `--write --allow-production` |
|---|---|---|---|---|
| Read | runs | runs | runs | runs |
| Write | runs | runs | runs | runs |
| Destructive | runs | asks | runs | refused |
| Administrative | runs | asks | refused | refused |

The command line and MCP only read without `--write`, and on production without
`--allow-production` too. A refusal comes before the operation reaches the server, says
which one and why, and ends the script even inside `try`/`catch`. On production, a write that
does not fit in the open transaction asks too, since it saves what is there. How the TUI asks is in
[Production safety](production-safety.md#mongodb), and what the AI agent may do, in [AI
agent](ai-agent.md#mongodb).

The full guarantee is still a database user that cannot write. For the connections you
only browse with databasetui, create one with the `read` role, in mongosh:

```js
db.getSiblingDB("admin").createUser({
  user: "reader",
  pwd: passwordPrompt(),
  roles: [{role: "read", db: "shop"}]
})
```

## Command line and MCP

The [command line](cli.md) and the [MCP server](mcp.md) open MongoDB connections. They only
read, and a script that writes ends in `read_only`, unless you allow writes with `--write`
(in MCP, through the `execute` tool).

```sh
databasetui query -c shop "
const paid = {status: 'paid'}
print('paid:', db.orders.countDocuments(paid))
db.orders.find(paid).sort({at: -1}).limit(5)"
```

- `query` takes a whole script: its statements run in order, and the result is the last
  one's. What `print` wrote comes back in a `log` array (above the grid in `table`, on
  stderr in the other text formats).
- A `SELECT` runs too, alone or among the statements of the script (see
  [SQL on MongoDB](mongodb-sql.md)).
- With `--write`, on a replica set or a sharded cluster, the script runs in one transaction:
  all of it stays or nothing does, except what cannot run in one. `atomic` in the answer
  says which. The rules are in [Writing to MongoDB](cli.md#writing-to-mongodb).
- In MCP, the script goes in `script` or in `sql`; `list_connections` says
  `"language": "mongodb-shell"` for a MongoDB connection.
- Each call starts with a fresh JavaScript context: a variable or a `use` does not carry
  over to the next call.
- `--format json` and `jsonl`, and the MCP replies, write the documents in relaxed
  Extended JSON, in the order of their keys.
- `schemas` lists the databases, `tables` the collections, and `describe` a collection's
  fields and indexes. It takes the whole collection name (`a.b` is the collection `a.b`):
  pick the database with `-d` (in MCP, `schema` or `database`).
- `--url` takes `mongodb://` and `mongodb+srv://` addresses with one host (see
  [Connections and passwords](cli.md#connections-and-passwords)).

## Settings

`[mongodb]` in `config.toml` applies to the TUI, the command line and the MCP server:

```toml
[mongodb]
sample_size = 100       # documents sampled to infer a collection's fields
memory_limit_mb = 256   # memory a tab's JavaScript may use
stack_limit_kb = 1024   # stack a tab's JavaScript may use
```

The fields of a collection, in the Databases tree, in autocomplete and for the AI agent,
come from a sample of its documents, so a field few documents have may be missing. The
ranges are in the [configuration reference](../reference/config.md#mongodb).

## Limitations

What does not work on MongoDB, or works in another way, is listed in
[Known limitations](../reference/limitations.md#mongodb).
