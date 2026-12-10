---
title: Output and history
description: The Output panel records every run, with row counts, filters and search.
---

The Output records every run, including large queries whose final row count arrives after the first page. This page covers how entries are updated and how to filter and search them.

![Browsing the output history](../../media/output.gif)

The Output records a large `SELECT` at its first page as `500+ rows`
and updates that entry when the query ends: the final count once all pages have been
loaded (scroll to the end, e.g. with `Ctrl+End`), the error if a later page fails, or
the rows loaded so far (still with `+`) when you stop it. The entry keeps the time to
the first page. `f` cycles the filter between all entries, the current tab and the
tab's connection; the tab filter also finds runs of earlier sessions of a restored tab.
`/` filters the loaded entries by SQL, connection or error, ignoring case and accents.
Runs of the AI agent are marked `[AI]`, those of the
[command line](cli.md) `[CLI]`, and those of the [MCP server](mcp.md) `[MCP]`.
