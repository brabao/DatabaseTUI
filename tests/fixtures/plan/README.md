# EXPLAIN fixtures

Real `EXPLAIN` outputs, used by the plan converter tests. Those of the SQL
databases come from the server matrix of `compose.yaml`, and each file is
exactly the text a driver receives: the single result cell for PostgreSQL,
MySQL and MariaDB (without its final newline), and `id|parent|detail` lines
for SQLite. Those of MongoDB come from other servers and were edited: see
[MongoDB](#mongodb).

| Folder | Server (`SELECT version()`) | Estimate | Analyze |
| --- | --- | --- | --- |
| `pg13` | PostgreSQL 13.23 | `EXPLAIN (FORMAT JSON)` | `EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON)` |
| `pg18` | PostgreSQL 18.7 | same | same |
| `mysql80` | MySQL 8.0.46 | `EXPLAIN FORMAT=TREE` | `EXPLAIN ANALYZE` |
| `mysql84` | MySQL 8.4.13 | same | same |
| `mariadb106` | MariaDB 10.6.28 | `EXPLAIN FORMAT=JSON` | `ANALYZE FORMAT=JSON` |
| `mariadb114` | MariaDB 11.4.14 | same | same |
| `sqlite` | SQLite 3.54.1 (bundled, libsqlite3-sys 0.40.0) | `EXPLAIN QUERY PLAN` | none (SQLite cannot measure a plan) |

Files are named `<query>.<estimate|analyze>.<json|txt>`: `.json` for
PostgreSQL and MariaDB, `.txt` for MySQL (tree text) and SQLite. Queries
(`queries/`): `join`, `aggregate_sort`, `subquery`, `cte`, `union`,
`in_subquery`, `update`. They are portable, so every dialect runs the same
text. `schema.sql` plus `data.<dialect>.sql` build 200 customers, 600 orders
and 1800 order items, followed by `ANALYZE` / `ANALYZE TABLE`, so estimates
are realistic.

The `analyze` capture of `update` runs inside a transaction that is rolled
back. All servers accepted it (MySQL 8.0 and 8.4 included), so there are no
`*.error.txt` files; if a future server refuses, the capture script stores the
server's error text in `update.analyze.error.txt`.

## Recapturing

```sh
scripts/capture-plans.sh                # everything
scripts/capture-plans.sh pg18 sqlite    # some services
```

The script starts the named `compose.yaml` services (never the sshd ones),
loads the schema and writes the files with each container's own client. The
SQLite files come from the ignored `capture_sqlite_plans` test in
`tests/sqlite_driver.rs`. Timings and some estimates vary slightly between
runs, so a recapture produces a noisy diff; do it only when adding a server
or query.

## MongoDB

| Folder | Server | Files |
| --- | --- | --- |
| `mongo60` | MongoDB 6.0.28, a single server | `<query>.<estimate\|analyze>.json` |
| `mongo80` | MongoDB 8.0.40, a single server | same |
| `mongo80` | MongoDB 8.0.40, a cluster of two shards, `a` and `b` | `cluster_<query>.<estimate\|analyze>.json` |

Each file is the text the MongoDB session returns: the reply of the `explain`
command (`queryPlanner` for the estimate, `executionStats` for analyze) in
relaxed Extended JSON, indented, without its `$clusterTime` and
`operationTime`. The queries (the cluster has only `index_sort` and `group`):

| Query | Statement |
| --- | --- |
| `collscan` | `db.orders.find({total: {$gt: 500}})` |
| `index_sort` | `db.orders.find({status: 'paid', customer_id: {$lte: 100}}).sort({total: -1})` |
| `group` | `db.orders.aggregate([{$match: {total: {$gt: 500}}}, {$group: {_id: '$status', total: {$sum: '$total'}}}])` |
| `lookup_facet` | `db.orders.aggregate([{$match: {status: 'paid'}}, {$lookup: {from: 'customers', localField: 'customer_id', foreignField: '_id', as: 'customer'}}, {$facet: {by_city: [{$sortByCount: '$customer.city'}], top: [{$sort: {total: -1}}, {$limit: 3}]}}])` |
| `time_series` (8.0 only) | `db.readings.aggregate([{$match: {v: {$gt: 50}}}, {$group: {_id: '$m', total: {$sum: '$v'}}}])` |

In 8.0 the slot-based engine runs `group`, `time_series` (by blocks of values)
and the `$lookup` of `lookup_facet`. The classic one runs everything else.

**The files were edited after the capture**, so that they hold nothing of the
machine they came from: `serverInfo` keeps only the version (the host is
`mongo`, the port 27017 and `gitVersion` zeros), the shards are at
`shard-a:27017` and `shard-b:27017`, and the session and collection ids, the
session's part of `comment`, and the times and signatures of `$clusterTime` are
zeros (or ones). Nothing else was changed.

To capture them again, load this in `mongosh` on a new server of each kind,
open a session of the driver on database `shop` with `open_session` and write
the `text` of `Session::explain` for each statement, with and without
`analyze`; then make the same edits.

```js
db = db.getSiblingDB('shop');
if (db.hello().msg === 'isdbgrid') { // the cluster
  sh.enableSharding('shop');
  sh.shardCollection('shop.orders', {_id: 1});
  sh.splitAt('shop.orders', {_id: 301});
  sh.moveChunk('shop.orders', {_id: 1}, 'a');
  sh.moveChunk('shop.orders', {_id: 301}, 'b');
}
const status = ['new', 'paid', 'sent', 'done'];
db.customers.insertMany(Array.from({length: 200}, (_, i) => (
  {_id: i + 1, city: 'city ' + (i % 10)})));
db.orders.insertMany(Array.from({length: 600}, (_, i) => (
  {_id: i + 1, customer_id: i % 200 + 1, status: status[i % 4], total: (i * 37) % 1000})));
db.orders.createIndex({status: 1, customer_id: 1});
// For `time_series`.
db.createCollection('readings', {timeseries: {timeField: 't', metaField: 'm'}});
db.readings.insertMany(Array.from({length: 20000}, (_, i) => (
  {t: new Date(1700000000000 + i * 1000), m: 'm' + i % 4, v: i % 100})));
```
