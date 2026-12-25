---
title: AI agent
description: Ask questions about your data in plain language; the agent explores the database and runs SQL, or MongoDB shell scripts, for you, read-only or inside a transaction you decide on.
---

The AI tab is an agent that talks with you about the database of the editor tab you are in. It reads the structure, runs queries, compares the results and answers. Two uses guide it: answering questions about your data ("what was this month's revenue?") and investigating a result ("why did this sum come out as X and not Y?"). Everything it runs shows in the tab and in the Output history, and nothing it changes is final until you say so.

![Asking the AI agent why a query is slow and letting it add an index](../../media/ai.gif)

It runs on the Anthropic, OpenAI or xAI API with your own key, on any model of [OpenRouter](https://openrouter.ai) that can call tools (GPT, Grok, Gemini, DeepSeek and many others), or on a [local model with Ollama](#local-models-with-ollama), with no key: see [Choose the model](#choose-the-model). Unless the model is local, your questions, the structure of the database and the rows of the queries the agent runs leave your machine (see [What goes to the provider](#what-goes-to-the-provider)).

## Quick start

You need a saved [connection](connections.md) and **one** of these providers:

| Provider | Models | Pick it if | You need | Who gets your data |
|---|---|---|---|---|
| Anthropic (default) | Claude | you have an Anthropic key | a key from [platform.claude.com](https://platform.claude.com) | Anthropic |
| OpenAI | GPT | you have an OpenAI key | a key from [platform.openai.com](https://platform.openai.com/api-keys) | OpenAI |
| xAI | Grok | you have an xAI key | a key from [console.x.ai](https://console.x.ai) | xAI |
| OpenRouter | hundreds, of many companies, with one key | you want to choose or compare models | a key from [openrouter.ai](https://openrouter.ai/settings/keys) | OpenRouter and the company that runs the model |
| Ollama | the ones you install | your data cannot leave your machine | [Ollama](https://ollama.com) running, and a good GPU or patience | nobody |

All but Ollama charge per use, on an account with credit there. A ChatGPT, Claude or Grok subscription is not an API key and does not work here (see the [FAQ](../faq.md#can-i-use-my-chatgpt-or-claude-subscription-in-the-ai-tab)).

**With OpenAI, xAI or OpenRouter:**

1. Create a key at the provider and add some credit to the account.
2. In databasetui, choose the tab's connection with `F6` and open the AI tab with `Alt+5`.
3. Press `Ctrl+P`, run "AI: choose the model", pick a model of that provider and press `Enter`. On OpenRouter, pick one marked `★`.
4. The key dialog opens: paste the key and press `Enter`. It is asked only once.
5. Type a question and press `Enter`. The first one on each connection shows a notice about what is sent; `Enter` accepts it.

**With Anthropic:** do steps 2, 4 and 5 (send the question first and the key dialog opens by itself). There is nothing to choose: it is the default.

**With Ollama:** see [Local models with Ollama](#local-models-with-ollama).

The agent starts in [Read-only mode](#the-two-modes): it cannot change your data until you switch the mode yourself.

## Set the API key

Each provider has its own key, and only the one you use needs it (Ollama has none):

| Provider | Environment variable | Id in the system keyring |
|---|---|---|
| Anthropic | `ANTHROPIC_API_KEY` | `ai-provider:anthropic` |
| OpenAI | `OPENAI_API_KEY` | `ai-provider:openai` |
| xAI | `XAI_API_KEY` | `ai-provider:xai` |
| OpenRouter | `OPENROUTER_API_KEY` | `ai-provider:openrouter` |

The environment variable wins when it is set: a key saved in the dialog is not used while it exists. The system keyring, where the passwords of connections are too, is looked up the first time the AI tab is shown with that provider.

To type the key of the provider in use, press `Ctrl+P` and run "AI: set the API key" (or send a question with no key: the dialog opens by itself and sends the question once the key is saved). `Enter` saves it, `Ctrl+D` deletes the saved key and `Esc` cancels. When the keyring is not available the key is kept in memory only, for the session, and the status bar says so.

The key never appears in `config.toml`, in the history, in an error message or on the screen. A key the provider rejects shows an error with the key that opens the dialog again.

## Choose the model

Press `Ctrl+P` and run "AI: choose the model", or click `❖` on the tab's top border:

```text
╭ AI model ──────────────────────────────────────────────╮
│ > gpt                                                  │
│                                context        in / out │
│  ★ openai/gpt-6-luna                1M     0.05 / 0.25 │
│  ★ openai/gpt-6.2-sol               1M          2 / 10 │
│ ● in use · ★ recommended · US$ per million tokens      │
╰ Type to search · Enter choose · Esc cancel ────────────╯
```

The models and prices above are an example; the list always shows the current ones.

| In the list | What it is |
|---|---|
| `Anthropic · …` | The model of your `config.toml`, on the Anthropic API, with your Anthropic key |
| `OpenAI · …`, `xAI · …` | A GPT or Grok model, straight from the company, with your key there (`own key` in the price column). Only the ones that did well in our tests are listed; [any other](#use-another-model-of-openai-or-xai) goes in `config.toml` |
| `Ollama · …` | A model installed in your Ollama that can call tools |
| `company/model` | An OpenRouter model, with your OpenRouter key. Only the ones that can call tools are listed, since the agent works through them |
| `●` | The model the current conversation uses |
| `★` | Recommended: in our tests it explored a small database and found why a sum came out wrong |
| `context` | How many tokens the model can read at once (`262k`, `1M`) |
| `in / out` | US dollars per million tokens sent / received; `free`, or `—` when it varies or is not known. `own key`: see the price at the company. `local`: free, it runs on your Ollama |

Type to search (part of the name is enough), `↑`/`↓` and `PgUp`/`PgDn` move, `Enter` chooses and `Esc` changes nothing. The same model can be there twice (`xAI · grok-4.7` with your xAI key and `x-ai/grok-4.7` through OpenRouter); a search shows first the one whose key is in use or in its environment variable.

> **Models without `★` need care.** Many of them, the small and cheap ones above all, use the tools correctly and then answer wrongly with confidence. Read the SQL the agent shows before you trust the number.

What happens when you choose:

- **It is remembered.** The choice is kept in `session.toml` for the next runs and rules over `[ai] provider` in `config.toml`. To go back, choose the model of your `config.toml` in the same list.
- **The conversation starts over** in the current editor tab, because a model cannot continue another one's reasoning. If the agent has a transaction open, you are asked to commit or roll back first, and `Esc` keeps the conversation with its model. The other editor tabs go on with theirs until you start a new conversation in them.
- **The key is asked for** if that provider has none yet.

OpenRouter's models come from its site when you open the list, without your key, and are kept until you quit; Ollama's are asked every time. With no network it says so and still offers the others.

To set OpenRouter in a file instead (for example, to share your settings between machines), use `config.toml`; the model id is the one the list shows:

```toml
[ai]
provider = "openrouter"

[ai.providers.openrouter]
model = "x-ai/grok-4.7"
effort = "medium"
```

A choice made on the screen still wins over this file.

### Use another model of OpenAI or xAI

Write its id, as the company names it, in `config.toml`. It then appears in the list too:

```toml
[ai]
provider = "openai"

[ai.providers.openai]
model = "gpt-6.1-terra"
```

For Grok, use `provider = "xai"` and `[ai.providers.xai]`. The model has to be one that calls tools through the company's Responses API; if it is not, the provider's error says why.

## Local models with Ollama

[Ollama](https://ollama.com) runs models on your own computer. There is no key and no cost, and nothing you ask or read from the database leaves the machine.

1. Install Ollama and a model that can call tools:

   ```sh
   ollama pull qwen3
   ```

2. Give the models more context. The agent reads schemas and rows, and the usual 4,096 tokens are full after a question or two. Close Ollama and start it with:

   ```sh
   OLLAMA_CONTEXT_LENGTH=32768 ollama serve
   ```

   If Ollama runs as a service, set the variable there. More context takes more memory.
3. In databasetui, open the AI tab (`Alt+5`), press `Ctrl+P`, run "AI: choose the model" and pick an `Ollama · …` one.

What to expect:

- **The model decides the quality.** In our tests, one of 4 billion parameters used the tools and answered simple questions right, but at times wrote the query without running it (asking it to run it was enough). Prefer the largest model that fits in your GPU's memory, and check the SQL.
- **It can be slow.** Without a GPU, an answer takes from seconds to minutes. databasetui waits up to 10 minutes for a model that is silent while it loads or reads; `F9` cancels.
- **Only models that can call tools are listed.** If yours is missing, `ollama show <model>` tells its capabilities.
- **Cloud models are not local.** The ones whose name ends in `cloud` go through your Ollama to the servers of Ollama, the company. The list marks them `Ollama account`, and they have a notice of their own.

To use Ollama on another machine of your network, give its address:

```toml
[ai]
provider = "ollama"

[ai.providers.ollama]
model = "qwen3:14b"
base_url = "http://192.168.0.10:11434"
```

Then the data goes to that machine, over plain HTTP with an `http://` address, and the notice names it. If your system has a proxy (`HTTP_PROXY`), add the address to `NO_PROXY`. LM Studio and other local servers are not supported yet.

## The AI tab

`Alt+5` shows the AI tab in the bottom dock, focuses it and, pressed again with it focused, hides the panel (the same as `F3` and `F4` for Result and Output). The tab belongs to the editor tab you are in:

- There is **one conversation per editor tab**, because the connection is chosen per tab (`F6`). Switching editor tabs switches the conversation. Closing the tab drops it.
- Choosing another connection for the tab starts a new conversation.
- Without a connection the tab says how to choose one; without a key, how to set it.
- Conversations are not saved: quitting the app ends them.

The header shows the connection, the model and the mode; after each answer a line under the transcript shows the tokens of the question. The transcript shows what you wrote, the agent's text (streamed as it arrives), a one-line summary of its reasoning, and **one line per tool call**: the SQL, the rows returned and the time, or the error.

| Key | Action |
|---|---|
| `Alt+5` | Show, focus or hide the AI tab |
| `Enter` | Send the question |
| `Ctrl+N` | New conversation |
| `Ctrl+L` | Switch between Read-only and Free mode |
| `Space` | Expand or collapse the selected call |
| `y` | Copy the selected call's SQL |
| `o` | Open the selected call's SQL in a new console of the same connection, on the database where it ran |
| `F9` | Cancel the answer in progress and the agent's running query |
| `F7` / `F8` | Commit / roll back the agent's transaction (Free mode, AI tab focused) |

Typing goes to the question line, so `Space`, `y` and `o` only act when a call is selected (pasted text goes there too, with its line breaks turned into spaces): with the line empty, `↑` selects the last call and `↑`/`↓` move between calls; `Esc` or typing a character goes back to the line. `PgUp`/`PgDn` scroll. "Choose the model" and "set the API key" are only in the palette. All keys can be remapped in `[keys]` and `[keys.ai]` (see [Remapping keys](../customization/remapping-keys.md)) and are listed in [Shortcuts](../reference/shortcuts.md#ai-panel-focused).

The agent runs outside the interface thread: the editor stays usable while it works, and a question can be cancelled with `F9` at any time (the conversation stays as it was up to there). `Ctrl+L` is refused while a question runs; `Ctrl+N` cancels it and starts over.

Opening a call's SQL in a console (`o`) lets you run it yourself and see the full grid; the agent only sees the rows described [below](#limits-and-cost).

## The two modes

| | Read-only (default) | Free |
|---|---|---|
| The agent can | run queries | run any single statement except transaction control |
| Changes | none can take effect | stay pending in a transaction until **you** commit or roll back |
| Header | `● Read-only` | `● Free · transaction open (n changes)` |

The mode is **never saved**: every new conversation and every start of the app begins in Read-only. Switching to Free does not ask anything; switching back to Read-only with a transaction open first asks to commit or roll back. The model is told about the change with a message in the conversation.

The details from here on are those of the SQL databases; what is different on MongoDB is in [MongoDB](#mongodb).

In both modes the agent runs **one statement per call**, and its session is set up so that the server reads the text the same way the statement guard does:

- MySQL and MariaDB: the session's `sql_mode` drops `ANSI_QUOTES`, `NO_BACKSLASH_ESCAPES` and the modes that include them (`ANSI`, `DB2`, `MAXDB`, `MSSQL`, `ORACLE`, `POSTGRESQL`), so `"…"` is a string and `\` escapes in it.
- PostgreSQL: the session sets `standard_conforming_strings = on`, so `\` is an ordinary character in `'…'`.
- MySQL, MariaDB and PostgreSQL: before running a statement, the agent's session asks the server to parse it (it prepares it, which runs nothing); text that the server reads as more than one statement is refused.

So that this holds for the whole conversation, the guard refuses, in both modes, any statement that changes these settings, `autocommit` or the client character set: a `SET` of `sql_mode`, `standard_conforming_strings`, `autocommit`, `character_set_client`, `character_set_connection`, `client_encoding` or the lock limits of Free mode below (`lock_timeout`, `idle_in_transaction_session_timeout`, `innodb_lock_wait_timeout`, `lock_wait_timeout`, `idle_transaction_timeout`) in any spelling (`SET SESSION …`, `SET @@…`, `SET LOCAL …`), `SET NAMES`, `SET CHARACTER SET`, `RESET` of them, `RESET ALL`, `DISCARD ALL`, `UPDATE pg_settings` and `set_config(…)` of them. The refusal goes back to the agent as an error. Your own tabs are not affected. In Free mode the agent can still change these settings indirectly, with a PostgreSQL `DO` block or MySQL `PREPARE` and `EXECUTE` (`EXECUTE` asks first); the server's parse check still keeps every call to a single statement.

**The database it uses** starts as the tab's. The agent can move with a `USE` (MySQL and MariaDB), and stays there, also after a change of mode or a lost connection, until you choose another database for the tab: then its next statement runs in that one. With its transaction open, on a SQL database, it only moves when the transaction ends. The dialog before a statement names the database where it will run, and your yes counts only for that one. If the session is in another by then, the dialog comes back and says `Nothing ran: the database is no longer the one you were asked about.` If the server does not say which database the session is in, the statement is refused.

### Read-only mode

Two layers protect it, and the second one is the guarantee:

1. **Before sending**, the statement guard accepts exactly one statement that starts with `SELECT`, `WITH` (without a data-changing statement inside), `VALUES`, `TABLE`, `SHOW`, `DESCRIBE`/`DESC` or `EXPLAIN`. It also refuses `SELECT … INTO OUTFILE`/`DUMPFILE` (which write a file on the server) and MySQL executable comments (`/*! … */`). The rest returns to the agent as an error saying the mode is Read-only.
2. **The database refuses to write.** The agent has its own session, separate from the tab's:
   - PostgreSQL: each command runs inside `BEGIN READ ONLY` … `ROLLBACK`.
   - MySQL and MariaDB: each command runs inside `START TRANSACTION READ ONLY` … `ROLLBACK`, and only statements that return rows, plus `USE`, are sent (a first-word allowlist).
   - SQLite: the file is opened read-only (an open mode, not a `PRAGMA` that the SQL itself could turn off).

This protects your data and your schema. It does **not** cover what a read-only transaction does not stop: administrative functions that write nothing to a table (such as `pg_terminate_backend`) and extensions that open another connection (such as `dblink`). For a full guarantee, save a connection that logs in as a database user that only has `SELECT`, and use it for the agent.

### Free mode

- The agent's session is in manual transaction mode: the first command opens a transaction and everything stays in it. Nothing is final until **you** press `F7` (commit) or `F8` (roll back) with the AI tab focused (both are in the palette too). The agent cannot commit or roll back, and `BEGIN`, `COMMIT`, `ROLLBACK`, savepoints, `SET autocommit` and `SET TRANSACTION` are refused with an explanation.
- The header shows `● Free · transaction open (n changes)` with the number of statements that wrote.
- On PostgreSQL, statements that cannot run in a transaction (`VACUUM`, `CREATE INDEX CONCURRENTLY`, `CREATE DATABASE` and the like) are refused.
- On PostgreSQL, once the transaction is open, each statement runs under a savepoint of its own: a statement that fails, is cancelled or times out undoes only itself, and the earlier changes stay pending (an error would otherwise abort the whole transaction). This is invisible to you and to the agent. If the transaction still ends up failed, it is rolled back and both of you are told, as below.
- On MySQL and MariaDB, a statement that commits by itself (DDL such as `CREATE TABLE` or `ALTER TABLE`) pauses the agent and asks you first: it makes everything pending in the transaction final at once.
- Pending changes hold row locks, so other sessions that touch those rows wait until you decide. So that walking away from the screen never blocks them for long, the agent's session has the server end a transaction left idle for **10 minutes** (`idle_in_transaction_session_timeout` on PostgreSQL, `idle_transaction_timeout` on MariaDB): the server rolls it back and closes the session, and the status bar and the agent are told, as below. MySQL has no such setting. The agent's statements also wait at most **10 seconds** for a lock held by someone else (`lock_timeout`; `innodb_lock_wait_timeout` and `lock_wait_timeout`) and then fail, undoing only themselves, instead of queueing other sessions behind them. Where the server or the database user already sets a stricter value, that one stays.
- On a production connection, a destructive statement (see [Production safety](production-safety.md)) pauses the agent and asks you, as in the editor.
- These two questions open a dialog (`Enter` approves, `Esc` declines; the agent is told if you decline) **only while the AI panel of that editor tab has focus**. Until then the panel says the agent is waiting for your confirmation, so a key meant for the editor never answers it.
- Closing the editor tab, quitting, choosing another connection or database for the tab, editing or deleting the connection, starting a new conversation or going back to Read-only with the agent's transaction open asks to commit or roll back first, as it does for the editor's own transaction (see [Transactions](transactions.md#closing-with-a-transaction-open)).
- If the transaction is lost without your decision (the statement timed out and was cancelled, the connection dropped, the server rolled it back or left it failed), the status bar says so and the agent is told that it was rolled back. It is never ended silently.

## MongoDB

On a MongoDB connection the agent writes JavaScript of the MongoDB shell, with the methods of the [MongoDB guide](mongodb.md#the-editor), one statement per call. A `SELECT` runs too (see [SQL on MongoDB](mongodb-sql.md)). Variables stay for its next calls. The tab, the keys and the two modes are the same; what changes is below.

**Read-only** works on any server. The agent can only read: a write, a change to the structure or an administrative command is refused before it reaches the server. MongoDB has no read-only session, so it is databasetui that refuses, not the server: for a full guarantee, use a connection whose user only has the `read` role (see [Safety](mongodb.md#safety)).

**Free** needs a replica set or a sharded cluster. On a standalone server there is no transaction for you to confirm, so `Ctrl+L` stays in Read-only and says `Standalone MongoDB: no transactions to confirm, so use the Read-only mode.` Before the tab has connected, databasetui does not know the kind of server yet: the mode does change to Free, and the first script of the agent is refused with that same message. Press `Ctrl+L` again to go back.

### Confirm what it wrote soon

The agent's first write opens the transaction, and `F7` commits or `F8` rolls back with the AI tab focused. The server ends the transaction **about 60 seconds after it opens**, not after 10 idle minutes: read the change and decide right away. If the time runs out, nothing in it was saved, and the status bar says so. The seconds that the model takes to write its next step count too: with a slow one, such as a [local model](#local-models-with-ollama) without a GPU, ask for one change at a time.

MongoDB has no savepoints either. When a statement of the agent fails or passes `query_timeout`, everything you had not committed is undone, what earlier statements wrote included. The agent is told, and can write it again. Declining an operation keeps what earlier statements wrote. What the same statement wrote in the transaction before the question stays too, waiting for you, unless it was that statement that opened the transaction: then it is undone.

### When it asks you

| The agent wants to run | Normal connection | Production |
|---|---|---|
| a write that fits in the transaction | runs | runs |
| `deleteMany({})`, `updateMany({}, …)` or a `bulkWrite` with one of them | runs | asks |
| what does not fit in it: changes to the structure (`createIndex`, `createCollection`, `drop`, `dropDatabase`, `renameCollection`…), `$out`, `$merge`, writes to capped or time-series collections | asks | asks |
| an administrative command, or a write to `admin`, `config`, `local` or a `system.*` collection | asks | asks |

What does not fit in the transaction is final as soon as it runs, and first commits what the agent wrote before it. The dialog says each of these things in a line:

- `This runs outside the transaction and cannot be rolled back.`
- `It also saves what the agent wrote before it.`
- `Capped collection: new documents remove the oldest ones.`

`y` runs the operation; `n` or `Esc` declines, and the script stops there. **`Enter` does nothing** in this dialog, and `y` only counts after a moment without typing, as in [Production safety](production-safety.md#mongodb). The dialog opens only while the AI tab of that editor tab has focus. Until then the status bar shows which keys lead to it: `Alt+5: shop.js's agent waits for you`. The wait does not count in `query_timeout`. Hiding the panel declines.

The dialog shows the whole operation, with two exceptions:

- **Documents to insert:** it shows the first one, with its texts of more than 80 characters cut, and says how many there are and their size.
- **A `bulkWrite` that stays in the transaction**, which asks on production: it shows the operations that empty or change a whole collection, and only counts the others (of the inserts, it shows the first). Those are what the agent may do without a question, and they wait for your `F7` or `F8`.

The agent cannot ask about an operation of more than 4,000 characters: it is told to use a smaller one.

### What became of its writes

When something goes wrong, part of what the agent wrote may be saved and part not. The AI tab lists each write, and the agent gets the same list, so that it does not write anything twice:

- `Saved`: it is in the database.
- `Not saved`: nothing of it stayed.
- `Nobody knows whether these were saved: check the data`: the answer of the server did not come, or the operation may have stopped in the middle. Look at the documents before you ask the agent to go on.
- `In the open transaction`: it waits for your `F7` or `F8`.

The status bar has the count, such as `Agent's writes: saved 1, lost 2, unknown 1. AI tab: Alt+5.`

## What goes to the provider

Each question sends to the provider:

- The **system prompt**: the role, the working rules, the engine and version, the current database, the schema search path and, when no more than 200 tables and views are cached, their names. Past that, the agent uses `list_tables`. It also holds the mode; a later change is sent as a message instead.
- Your **questions** and the agent's own earlier messages, including the summary of its reasoning.
- The **results of its tools**: schemas and tables (from the metadata cache); for each table it describes, its columns, primary key, indexes (names and columns), foreign keys and the foreign keys of other tables that point at it; and the rows of each `run_sql`, cut as described [below](#limits-and-cost). These are real rows of your database. On MongoDB they are, for each collection it describes, the fields with their types (from a sample of the documents) and the indexes, and, for each `run_query`, the documents, what the script printed and the replies to its writes.
- The **editor context**, only when the agent asks for it (`get_editor_context`): the statement under the cursor or the selection, and the last one run in the tab, with a summary of its result.

The API key is sent as the request's credential and nowhere else. There is no masking of columns and no per-connection restriction: what the connection's user can read, the agent can send. The first time you ask a question on a connection, a notice names the provider and the model and asks to accept (`Enter`). The acceptance is saved with the connection in `connections.toml` (`ai_notice_accepted = true` for Anthropic, the names of the others in `ai_notice_accepted_for`) and is not asked again for that provider; declining (`Esc`) sends nothing and keeps the text you typed.

With OpenRouter, all of this goes to OpenRouter **and** to the company that runs the model you choose, now or later. Which companies may keep or train on your data is set in the privacy settings of your OpenRouter account; databasetui sends nothing about it.

With OpenAI and xAI, each request asks the company not to store the answer (`store: false`), and the whole conversation goes again with every question; what they still keep, and for how long, is in the terms of your account.

With a local model of Ollama nothing leaves your machine: "the provider" above is a program on it.

The agent's statements go to the Output history marked `[AI]`, with their results, like yours.

## Limits and cost

The `[ai.agent]` settings in `config.toml` bound what the agent does (see the [configuration reference](../reference/config.md#aiagent)):

| Setting | Default | What it limits |
|---|---|---|
| `max_rows` | `200` (1 to 5000) | Rows of a result sent to the model. When there are more, it is told how many came and that there are more, and a query is stopped (a statement that writes runs to the end) |
| `max_steps` | `30` (1 to 200) | Tool calls per question. At the limit the agent stops and the tab says so; ask again to go on |
| `query_timeout` | `60` (1 to 3600) | Seconds per command. At the limit the statement is cancelled on the server and the agent gets an error |

A result sent to the model also has fixed limits: at most 32 KB of text, and each cell cut at 500 characters. Binary values go as `<N bytes>`. Database errors go back to the agent as errors it can read and fix.

The provider and model are in `[ai]` and `[ai.providers.<name>]`, unless you [chose another](#choose-the-model) on the screen: by default `claude-opus-5-5` with the `high` effort. `effort` is used with any model you choose on the same provider. The tokens of each question (in, out and read from the cache) show after the answer; there is no conversion to money, because prices change: multiply them by the prices of the [model list](#choose-the-model), or see the exact cost in your account at the provider.

One answer has at most 64,000 tokens on the Anthropic API, 32,000 on OpenAI and xAI, and 16,000 on OpenRouter and Ollama. xAI has no `max` effort: it becomes `xhigh`. OpenRouter sets aside the cost of the longest answer possible before it starts, so an expensive model can be refused for lack of credit while a cheap one still works.

A long investigation with many calls costs more: use "new conversation" (`Ctrl+N`) when you change subject, and a lower `effort` or `max_steps` to spend less.

## When something goes wrong

| What you see | What it means | What to do |
|---|---|---|
| "No … API key" | That provider has no key saved and its variable is not set | `Enter` in the AI tab to type it, or choose a model of the provider whose key you have |
| "Invalid API key" | The provider rejected the key (wrong, deleted or expired) | "AI: set the API key" in the palette. If the dialog says that the environment variable rules, fix the variable |
| "Not enough credit at the provider" | The account cannot cover the longest answer possible, even if it still has some credit | Add credit at the provider ([OpenRouter](https://openrouter.ai/settings/credits)) or choose a cheaper model |
| "The provider rejected the request: …" | The provider's own reason follows: a model that no longer exists, or a rule of your account | On OpenRouter, choose another model, or check the [privacy settings](https://openrouter.ai/settings/privacy), which can leave a model with nobody to run it. On OpenAI, some models may ask you to verify the organization first |
| "Ollama does not answer at …" | Nothing runs at that address | Open Ollama or run `ollama serve`; if it is elsewhere, set [`base_url`](#local-models-with-ollama) |
| "… exceeds the available context size" | The conversation no longer fits in the local model | Start a new one (`Ctrl+N`) and [raise the context](#local-models-with-ollama) |
| "Ollama: no installed model can call tools" | Ollama runs, but none of its models can be the agent | Install one that can, such as `qwen3` |
| "Rate limited" or "overloaded" | The provider is busy; databasetui already tried again twice | Wait a little and ask again |
| "OpenRouter: …" in the model list | The list did not come (usually no network) | Open the list again: it retries. The models of your `config.toml` still work |
| "… names no [ai.providers] entry" | The name in `config.toml` is wrong | Fix the file, or choose a model in the list |
| The answer does not match the data | The model made a mistake | Select the call with `↑` and press `o` to run its SQL yourself; prefer a `★` model |

The question you typed is never lost by a missing key or a declined notice: it stays in the input line.
