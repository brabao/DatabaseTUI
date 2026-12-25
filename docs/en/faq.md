---
title: Frequently asked questions
description: Short answers about passwords, colors in tmux and SSH, misaligned icons, Ctrl+Alt+L on KDE, keyboard and mouse use, updates, uninstalling, language, where files live, and the AI tab's models, cost and privacy.
---

Each answer is short and points to the page that covers the subject in full.

## Where are my passwords kept?

databasetui never writes a password to a file, a log, the history or a message. By default
it saves them in the system keyring (the Secret Service on Linux, the Keychain on macOS);
with no usable keyring it says so once and keeps them in memory only. Saved connections in
`connections.toml` never contain passwords. See [Connections](guides/connections.md#passwords) and
[Files and data](reference/files-and-data.md).

## Why do the colors look wrong in tmux or over SSH?

`colors = "auto"` reads `COLORTERM` and `TERM` once at startup, and over SSH `COLORTERM`
usually does not arrive. If your terminal supports truecolor, set `colors = "truecolor"` in
`[theme]`; otherwise `"256"` forces the fallback palette. See [Theme](customization/theme.md).

## Why are the icons misaligned or drawn as squares?

Not every terminal agrees on how wide an emoji is: some draw the 🛢️ of the Databases tree,
or the 📄 of the tabs, narrower or wider than the two columns databasetui gives them, so
the icon looks cut, overlaps its neighbour or leaves a gap. Set `icons = "none"` in
`config.toml` to draw no icons in the trees and tabs. Squares instead of icons mean `icons = "nerd"` without
a Nerd Font in the terminal: install one or go back to `icons = "emoji"`. See
[Icons](customization/icons.md).

## Why does Ctrl+Alt+L not format on KDE?

`Ctrl+Alt+L` is the screen-lock shortcut of KDE, Xfce and Cinnamon, which swallow it before
the terminal sees it. Use `Alt+Shift+F`, which formats too, or the command palette. See
[Format SQL](guides/format-sql.md#keys-and-scope) and the [shortcuts](reference/shortcuts.md).

## Can I use only the keyboard, or only the mouse?

The shortcuts are listed in [Shortcuts](reference/shortcuts.md), `F12` shows the help and
`Ctrl+P` opens the command palette with every action. The mouse works in the panels, the tabs, the dividers and the dialogs, with clickable
buttons on the borders and in the status bar (`buttons = false` hides them; see [Buttons](guides/mouse.md#buttons)), and
`mouse = false` leaves it to the terminal. See [Mouse](guides/mouse.md#selecting-text-with-the-terminal) and
[Remapping keys](customization/remapping-keys.md).

## How do I update it?

You don't need to: the TUI downloads and installs new releases on its own and asks you to
restart. `databasetui update` does it right away, and `updates = "notify"` or `"off"` in
`config.toml` turns it into a notice or turns it off. See
[Updates](getting-started/installation.md#updates).

## How do I uninstall it?

Delete the binary (`rm ~/.local/bin/databasetui`, or `cargo uninstall databasetui`); your
settings, connections and SQL files stay in their folders until you delete them too. See
[Installation](getting-started/installation.md#uninstall).

## How do I change the language?

Set `language = "en"` or `"pt-BR"` in `config.toml`; without it, `LANG` or `LC_ALL` starting
with `pt` selects Portuguese and anything else English. See [Language](customization/language.md).

## Where are my files?

On Linux, settings and connections are in `~/.config/databasetui/`, your SQL files in
`~/.local/share/databasetui/workspace/`; `databasetui --help` prints the folders in use. See
[Files and data](reference/files-and-data.md).

## Can the AI tab use GPT, Grok or Gemini?

Yes. With a key of OpenAI or xAI you use GPT or Grok directly; with one from
[OpenRouter](https://openrouter.ai), any of them and hundreds more. Open the AI tab (`Alt+5`),
run "AI: choose the model" in the command palette (`Ctrl+P`) and pick one. Google's own key is
not supported: use Gemini through OpenRouter. See
[Choose the model](guides/ai-agent.md#choose-the-model).

## Can the AI tab use a local model?

Yes, with [Ollama](https://ollama.com): no key, no cost, and your data stays on your machine.
Small models make more mistakes than the big companies' ones. LM Studio and other local servers
are not supported yet. See
[Local models with Ollama](guides/ai-agent.md#local-models-with-ollama).

## Can I use my ChatGPT or Claude subscription in the AI tab?

No: the subscriptions of those apps do not include the API, which is charged per use with a key
of its own. What you can do is the opposite: connect a coding agent that runs on your
subscription, such as Claude Code or Codex, to your databases with `databasetui mcp`. See
[MCP server](guides/mcp.md).

## How much does the AI tab cost?

databasetui charges nothing; the provider bills your account for the tokens used, which show
after each answer. The model list has the price of each OpenRouter model, and local models of
Ollama cost nothing. See
[Limits and cost](guides/ai-agent.md#limits-and-cost).

## Does the AI tab send my data somewhere?

Only after you ask a question and accept the notice of that connection. Then your question, the
structure the agent reads and the rows its queries return go to the provider. With no question
nothing is sent, and with a local model of Ollama nothing leaves your machine. See [What goes to the provider](guides/ai-agent.md#what-goes-to-the-provider).
