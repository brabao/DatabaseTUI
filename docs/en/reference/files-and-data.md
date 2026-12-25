---
title: Files and data
description: Where databasetui keeps its settings, connections, workspace, history and session.
---

| Path | Contents |
|---|---|
| `~/.config/databasetui/config.toml` | settings, created by the welcome screen on the first start (`language`, `clipboard`, `keymap`, `connect_timeout_secs`, `[editor]`, `[completion]`, `[format]`, `[theme]`, `[keys]`, `mouse`) |
| `~/.config/databasetui/snippets.toml` | your snippets (optional; see [Autocomplete and snippets](../guides/autocomplete-snippets.md)) |
| `~/.config/databasetui/connections.toml` | saved connections (see [Connections](../guides/connections.md#passwords); never contains passwords; those go to the system keyring; `ai_notice_accepted = true` marks a connection whose [AI notice](../guides/ai-agent.md#what-goes-to-the-provider) was accepted) |
| `~/.local/share/databasetui/workspace/` | your SQL files (see the [Editor](../guides/editor.md); and their `.editorconfig`) |
| `~/.local/share/databasetui/history.sqlite` | execution history (see [Output and history](../guides/output-history.md)) with the database and error position of each entry (mode 0600, last 5,000 entries) |
| `~/.local/share/databasetui/session.toml` | open tabs, connections and databases, cursors, panels and the AI model chosen on the screen (mode 0600) |
| `~/.local/share/databasetui/file-connections.toml` | the connection and database each workspace file remembers |
| `~/.local/share/databasetui/update.json` | when the TUI last checked for a new release (see [Updates](../getting-started/installation.md#updates)) |
| `~/.local/share/databasetui/drafts/` | unsaved-tab drafts, deleted on a normal quit (directory 0700, files 0600) |
| `~/.local/share/databasetui/instance.lock` | locked by the databasetui that owns the session and drafts (mode 0600) |

The paths above are the Linux ones (`$XDG_CONFIG_HOME` and `$XDG_DATA_HOME` move them). On
macOS both folders are `~/Library/Application Support/databasetui` (config files and data
side by side); on Windows they are `%APPDATA%\databasetui\config` and `\data`. `databasetui --help` prints
the folders in use.

The system keyring also holds the [AI agent's](../guides/ai-agent.md#set-the-api-key) API keys, one per provider, under ids such as `ai-provider:anthropic` (the provider's environment variable, such as `ANTHROPIC_API_KEY`, wins over it). Conversations with the agent are not saved.

Set `DATABASETUI_HOME=<dir>` to use `<dir>/config` and `<dir>/data` instead.

See the [configuration reference](config.md) for the contents of `config.toml`.
