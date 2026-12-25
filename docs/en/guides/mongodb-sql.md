---
title: SQL on MongoDB
description: Write a SELECT on a MongoDB connection, see the JavaScript it becomes, and know where its answer is not the one of a SQL database.
---

On a [MongoDB](mongodb.md) connection a tab takes JavaScript, and SQL too: a statement that
starts with `SELECT` is translated to an `aggregate` of the MongoDB shell and runs like any
other. The collection is the table, a document is a row and its fields are the columns. This
page covers what a `SELECT` may have, how to see its JavaScript, and what is different from a
SQL database. Only `SELECT` is translated: to write, use JavaScript (see
[Writing](mongodb.md#writing)).

## A first query

```sql
SELECT status, COUNT(*) AS orders, SUM(total) AS total
FROM orders
WHERE created_at >= DATE '2026-01-01'
GROUP BY status
ORDER BY total DESC
LIMIT 10
```

`F5` runs it, and the result fills the grid. This is the JavaScript that ran:

```js
db.orders.aggregate([
  {$match: {created_at: {$gte: ISODate("2026-01-01T00:00:00Z")}}},
  {$group: {_id: {k0: {$ifNull: ["$status", null]}}, a0: {$sum: 1}, a1: {$sum: "$total"}}},
  {$sort: {a1: -1}},
  {$limit: 10},
  {$project: {_id: 0, status: "$_id.k0", orders: "$a0", total: "$a1"}}
])
```

Each line inside the `[…]` is a stage, which takes the documents of the one before it:

- `$match` is the `WHERE`. It comes first, so the server can use an index on `created_at`.
- `$group` is the `GROUP BY`, with one `$sum` for the `COUNT(*)` and one for the `SUM`. The
  `$ifNull` puts the orders with no `status` in the same group as the ones where it is `null`.
- `$sort` and `$limit` are the `ORDER BY` and the `LIMIT`.
- `$project` is the list after `SELECT`: it gives the columns their names and their order.

## See the JavaScript of a SELECT

With the cursor in a `SELECT`, open the command palette (`Ctrl+P`) and choose "Show generated
JavaScript". A new tab opens with the SQL in comments and the `aggregate` below it. Nothing
runs, so it is a way to learn the shell, or a starting point for what SQL does not do here.

The new tab is JavaScript like any other. When you run it, a field that a document does not
have shows as missing instead of `NULL`, the columns can come in another order (or not at all,
when no document has them), and the notes about an [empty answer](#an-aggregate-without-group-by)
or a [wrong one](#dates) do not show. The text also runs in mongosh: in our tests, 20 different SELECTs (with `JOIN`,
groups, dates and `LIKE`) gave the same documents there, on MongoDB 6.0 and 8.0.

## What a SELECT may have

| Part | What it takes |
|---|---|
| Columns | `*`, fields, expressions, `AS`, `DISTINCT` |
| `FROM` | one collection, with an alias or without one |
| `JOIN` | `JOIN` and `LEFT JOIN`, one or more, with an `ON` (see [JOIN](#join)) |
| `WHERE`, `HAVING` | `=`, `<>`, `<`, `<=`, `>`, `>=`, `IN`, `BETWEEN`, `LIKE`, `ILIKE`, `IS NULL`, `AND`, `OR`, `NOT` |
| `GROUP BY` | fields, expressions, a column's name or its position |
| Aggregates | `COUNT(*)`, `COUNT(x)`, `COUNT(DISTINCT x)`, `SUM`, `AVG`, `MIN`, `MAX` |
| `ORDER BY` | fields, expressions, a column's name or its position, `ASC` and `DESC` |
| `LIMIT`, `OFFSET` | `LIMIT 10 OFFSET 20`, or `LIMIT 20, 10` |
| Expressions | `+`, `-`, `*`, `/`, `%`, `\|\|`, `CASE`, a date `+` or `-` an `INTERVAL` |
| Texts | `LOWER`, `UPPER`, `LENGTH`, `TRIM`, `SUBSTRING` (or `SUBSTR`), `CONCAT` |
| Numbers | `ABS`, `ROUND`, `CEIL`, `FLOOR` |
| Dates | `NOW`, `CURRENT_DATE`, `CURRENT_TIMESTAMP`, `YEAR`, `MONTH`, `DAY`, `HOUR`, `EXTRACT`, `DATE`, `DATE_TRUNC` |
| Any value | `COALESCE`, `IFNULL`, `NULLIF`, `CAST` |

A field inside a document is written as a path, and the column takes the name of its last part:

```sql
SELECT name, address.city, UPPER(address.state) AS state
FROM customers
WHERE address.city IN ('Recife', 'Natal') AND name LIKE 'A%'
ORDER BY name
```

The dots in a `FROM` are part of the name: `FROM app.logs` reads the collection `app.logs` of
the tab's database. For another database, run `use other` first.

[Autocomplete](autocomplete-snippets.md#mongodb) suggests in a `SELECT` the collections, their
fields and the words and functions accepted here, and `Ctrl+E` and `Alt+E` show its
[plan](explain.md#mongodb). A `SELECT` that cannot be translated is not sent to the server: the
error says which part, and its line and column. In a script, the statements before it have already
run.

## What is different from a SQL database

The first items are the ones that most often change an answer.

### Arrays

A field can hold an array, and `SUM` and `AVG` skip what is not a number: an array, but also a
text such as `'10'` or a `TRUE`. With orders such as
`{items: [{price: 10, quantity: 2}, {price: 5, quantity: 1}]}`, this answers 0:

```sql
SELECT SUM(items.price) AS total FROM orders
```

To calculate over the elements, use JavaScript, with a `$unwind`, which makes a document of
each one:

```js
db.orders.aggregate([
  {$unwind: "$items"},
  {$group: {_id: null, total: {$sum: "$items.price"}}}
])
```

In a `WHERE`, a field compared with a value is true when any element is, which is often what
you want. This finds the orders with the tag `gift` that have an item of more than 100:

```sql
SELECT _id FROM orders WHERE tags = 'gift' AND items.price > 100
```

`tags <> 'gift'` asks that no element be `gift`. Because any element counts, `items.price < 10`
and `NOT (items.price < 10)` can both find the same order.

### Dates

A date in MongoDB is a date, not a text: write it as `DATE '2026-01-31'` or
`TIMESTAMP '2026-01-31 10:30:00'`. They are UTC.

```sql
SELECT _id, created_at FROM orders
WHERE created_at >= DATE '2026-01-01' AND created_at < DATE '2026-01-01' + INTERVAL '1 month'
```

Compared with a text, a date is never equal, greater or less, so this finds nothing, and a
note below the grid says to write `DATE '…'`:

```sql
SELECT _id FROM orders WHERE created_at >= '2026-01-01'
```

With `<>`, in an `OR`, a `NOT`, a `CASE` or a `NULLIF`, in the `ON` of a `LEFT JOIN`, and in a
`HAVING`, rows can come all the same, and they can be wrong. There the note shows with rows too:

```sql
SELECT CASE WHEN created_at >= '2026-01-01' THEN 'new' ELSE 'old' END AS age, COUNT(*) AS orders
FROM orders
GROUP BY 1
```

Every order is `old` here. If the field really holds texts, the answer is right, and the note, which
says "If it is a date", is not for you.

To move a date use `INTERVAL` (`NOW() - INTERVAL '7 days'`, from seconds to years): a number
added to a field that is a date counts milliseconds.

### ObjectId

The `_id` that MongoDB makes is an `ObjectId`, not a text, and so are the fields that point to
it. Write `ObjectId('…')`:

```sql
SELECT * FROM orders WHERE customer_id = ObjectId('65a1b2c3d4e5f60718293a4b')
```

With the text alone, `customer_id = '65a1b2c3d4e5f60718293a4b'`, nothing is found, and a note
says so. For an `_id` that is a UUID, write `UUID('…')`.

### Quotes and names

Single quotes make a text, and double quotes (or backticks) make a name. A name needs them when
it is a word of SQL, or has a space or a hyphen (letters with accents need none):

```sql
SELECT "order", "delivery note" FROM shipments WHERE carrier = 'mail'
```

So `WHERE carrier = "mail"` compares the field `carrier` with a field `mail`, and a note says so in
the same places as the one about dates. Without the quotes, `SELECT delivery-note` is a subtraction
of two fields, and shows `NULL` with no note. Names keep their case: `Status` and `status` are two
fields. A name that no document has is not an error: the column is `NULL`, and a collection that does
not exist has no rows.

### LIKE

`LIKE` tells uppercase from lowercase, and `ILIKE` does not. Only a text matches them: a number
passes a `NOT LIKE`. In the pattern, `\%` and `\_` are the characters themselves.

A pattern with a `%` between two parts, as in the next one, is slow over very large texts: with
100 KB or more, a text that has the first part many times and not the second can take from 1 to
30 seconds. Put next to it a condition on another field that has an index, so that few documents
are read:

```sql
SELECT _id FROM logs
WHERE created_at >= DATE '2026-01-31' AND message LIKE '%timeout%retry%'
```

In such a pattern, `LIKE` finds the second part only up to about 200,000 characters after the
first one; beyond that, `NOT LIKE` is the one that is true. In a `CASE`, or over a function
(`LOWER(message) LIKE '%timeout%retry%'`), the query fails instead.

### JOIN

```sql
SELECT o.created_at, o.total, c.name
FROM orders o
JOIN customers c ON c._id = o.customer_id
WHERE c.address.state = 'PE'
ORDER BY o.created_at DESC
LIMIT 20
```

- **The joined collection needs an index** on the field of the `ON`. Without one, the server
  reads it whole for each row, and the query gets slow. An `_id` always has one; for another
  field, create it: `db.customers.createIndex({email: 1})`.
- **Every field needs its alias.** A collection has no list of columns that says whose `total`
  is, so with a `JOIN` a name alone is an error that shows what to write. The exception is the
  name of a column, in a `GROUP BY` or an `ORDER BY`.
- **The `ON` needs an equality** between a field of the new collection and one of a collection
  before it. More conditions can follow, with `AND`.
- **`SELECT *` shows one column per collection**, with the document inside. To have the fields
  side by side, name them, or open one collection: `SELECT o.*, c.name`.

### An aggregate without GROUP BY

As in SQL, it always has one row, also when nothing was found: `COUNT` is 0 and `MAX` is `NULL`.
`SUM` is another matter: of nothing it is 0 here, and `NULL` in SQL.

```sql
SELECT COUNT(*) AS orders, SUM(total) AS total, MAX(total) AS largest
FROM orders
WHERE created_at >= '2026-01-01'
```

That is a text compared with a date again, so the row is `0`, `0` and `NULL`, and a note below
the grid says why. In a `WHERE` like this one the notes show when a `SELECT` has no rows, or when
every column of this one row is what an empty collection would give. The documents found can also
add up to 0, or have only `NULL`: then the note shows below a right answer. With a `COUNT(*)` in the
columns, a count that is not 0 keeps it away.

### SQL and JavaScript in the same tab

A tab, a file or a command can have both. A `SELECT` goes on until a `;` or a blank line, as in
any SQL tab, so put a `;` between it and the JavaScript on the next line:

```js
SELECT status, COUNT(*) AS orders FROM orders GROUP BY status;
db.orders.find({status: "paid"}).limit(5)
```

- The word `SELECT` needs a space or a line break after it: `SELECT(total)` is a call of a
  JavaScript function.
- Where a statement may start, `--` and a space start a comment, in JavaScript too.
- A `SELECT` does not see the variables of a script, and it does not take parameters (`:name`).

### NULL and missing fields

A field that a document does not have is `NULL`, like one that is `null`, and the conditions
follow the logic of SQL: `status <> 'paid'` leaves out the orders with no `status`.

- **Order:** `NULL` comes first in an ascending `ORDER BY`, and last with `DESC`. MySQL and SQLite
  do the same, and PostgreSQL the opposite.
- **`CONCAT`** with a `NULL` is `NULL`, as in MySQL and as with `||`. PostgreSQL and SQLite skip the
  `NULL`: to do it here, use `COALESCE`:

```sql
SELECT CONCAT(name, ' ', COALESCE(surname, '')) AS name FROM customers
```

### Numbers and types

- Values of different types are never equal: `'10'` is not 10. A value of another type is in
  neither `total < 5` nor `NOT (total < 5)`. Between two fields of different types, `<` and `>`
  follow MongoDB's order of types, and so do `MIN`, `MAX` and `ORDER BY`.
- A function that gets a type it does not take, such as `LENGTH` or `CONCAT` of a number, fails the
  whole query, and not only that row: write `CONCAT(status, CAST(total AS TEXT))`. `LOWER`, `UPPER`
  and `SUBSTRING` do take a number or a date, as its text.
- A division by zero, also with `%`, fails the whole query too, and one of written numbers (`1 / 0`)
  even in a part of a `CASE` that no row reaches.
- A number with decimals such as 19.9 is not equal to a `Decimal128` of 19.9: compare it with
  `CAST(19.9 AS DECIMAL)`.
- `/` keeps the decimals. `ROUND(2.5)` is 2, the nearest even number, and `CAST(3.7 AS INT)` is 3.
- A whole number that goes over 64 bits in a calculation or in a `SUM` becomes one with decimals,
  and loses its last digits.
- A `NaN` is not found by `total < 5`, but in a `CASE`, between two fields and in a `MIN` or `MAX`
  it is less than any number.

### Texts

- Texts are in the order of their bytes: `Z` comes before `a`, and `é` after `z`.
- `LENGTH` counts characters: `LENGTH('ação')` is 4, as in PostgreSQL and SQLite. MySQL counts
  bytes, and gives 6.
- `LOWER` and `UPPER` only change letters without accents.
- `CAST(x AS TEXT)` writes as the server does: a date is `2026-01-31T00:00:00.000Z`, and `5.0`
  is `5`.

### More about arrays, dates, groups and names

- Between two fields, with an expression (`tags = LOWER('GIFT')`), in a function and in a `CASE`,
  an array is compared whole. An `ORDER BY` takes its least element, or the greatest with
  `DESC`. In a `GROUP BY`, a `DISTINCT` and a `COUNT` an array is one value: `[1, 2]` and `[2, 1]` are two
  groups. So are two documents with the same fields in another order.
- In the equality of an `ON`, a field in an array of documents joins by any of them, unless, in
  the new collection, one of them has no such field or a `null` in it. Another condition of the `ON` that cites a
  collection before it compares the array whole.
- The two ends of a `BETWEEN` can be true for different elements of an array, and a `null` in an
  array makes `IS NULL` true.
- A date minus another date is a number of milliseconds, and `CAST` between dates and numbers also
  counts them. The number has to be a `BIGINT`: with an `INT`, or a small whole number such as 1000,
  the query fails. Write `CAST(created_at AS BIGINT)` and `CAST(CAST(n AS BIGINT) AS DATE)`.
- `EXTRACT(SECOND FROM x)` has no fraction.
- The values of a `COUNT(DISTINCT x)` stay in the memory of the server: over 100 MB in a group,
  the query fails.
- `SELECT *, LOWER(name) AS name` changes the field `name` of the document that it shows.
- In an `ORDER BY`, a name inside an expression is the column when there is one with that name,
  and the field in SQL. With `-total AS total`, `ORDER BY total * 2` gives the opposite order.
  With the alias, `ORDER BY o.total * 2`, it is always the field.
- With a `JOIN`, a function in the `WHERE` over the first collection is also calculated for the
  documents that have no pair, and so it can fail in one of them.

## What is not accepted

| In SQL | Here |
|---|---|
| `INSERT`, `UPDATE`, `DELETE`, `CREATE TABLE`… | the shell's methods: `insertOne`, `updateMany`, `deleteMany`… (see [Writing](mongodb.md#writing)) |
| `EXPLAIN SELECT …` | `Ctrl+E` or `Alt+E` in the `SELECT` |
| `WITH`, `UNION`, a `SELECT` inside another | a `JOIN`, or JavaScript |
| `RIGHT JOIN` | swap the collections and use `LEFT JOIN` |
| `FULL JOIN`, `CROSS JOIN`, `NATURAL JOIN`, `USING`, `FROM a, b` | `JOIN` or `LEFT JOIN` with an `ON` |
| `HAVING n > 1`, where `n` is the name of a column | the aggregate again: `HAVING COUNT(*) > 1` |
| `SELECT DISTINCT *` | the names of the columns |
| `SUM(DISTINCT x)`, `COUNT(DISTINCT x, y)` | JavaScript: only `COUNT` takes a `DISTINCT`, of one value |
| `SELECT TOP 10 *` | `LIMIT 10` |
| `REGEXP`, `~` | `LIKE`, or `$regex` in JavaScript |
| `SUM(x) OVER (…)` | `$setWindowFields`, in JavaScript |
| `WHERE active` | `WHERE active = TRUE` |
| `WHERE total = NULL` | `WHERE total IS NULL` |
| `SELECT total > 100 FROM orders` | `CASE WHEN total > 100 THEN TRUE ELSE FALSE END` |
| `items[0]` | `$arrayElemAt`, in JavaScript |
| `total::text`, `CAST(total AS DECIMAL(10,2))` | `CAST(total AS TEXT)`, `ROUND(total, 2)` |
| `NULLS LAST` with `ASC`, `NULLS FIRST` with `DESC` | the order of `NULL` cannot change |
| `SELECT 1` | a `SELECT` needs a `FROM` |

For a function of another database, such as `ISNULL`, `LEFT` or `DATE_ADD`, the error says what to
write here. There is no `information_schema`: `show collections` lists the collections.

[Format SQL](format-sql.md) does not format a `SELECT` on a MongoDB connection.

## Command line, MCP and AI agent

The [command line](cli.md) and the [MCP server](mcp.md) take a `SELECT` where they take a script:

```sh
databasetui query -c shop "SELECT status, COUNT(*) AS orders FROM orders GROUP BY status"
```

It only reads, so it needs no `--write`. The [AI agent](ai-agent.md#mongodb) writes
JavaScript, and runs a `SELECT` too.
