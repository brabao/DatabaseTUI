---
title: Icons
description: Choose emoji, Nerd Font glyphs or no icons for the trees, the tabs and the buttons.
---

`icons` in `config.toml` chooses the glyphs databasetui draws. It is a top-level key, like
`mouse` and `buttons` (see the [configuration reference](../reference/config.md)):

```toml
icons = "emoji"   # the default; or "nerd", or "none"
```

| Value | Trees, tabs and editor header | Buttons |
|---|---|---|
| `"emoji"` (default) | Emoji: 🐘 PostgreSQL, 🐬 MySQL, 🦭 MariaDB, ⚡ ClickHouse, 🪶 SQLite, 🛢️ databases, 📁/📂 schemas and folders, 📄 files and tabs | Plain Unicode symbols (`▶ ■ ◇ ≡ ⌕ ⧉ ⤓ …`) |
| `"nerd"` | Nerd Font glyphs, with each engine's logo | Nerd Font glyphs |
| `"none"` | No icons | Plain Unicode symbols |

- **`emoji`** works in most terminals without extra fonts. Tables have no icon in the
  Databases tree.
- **`nerd`** needs a [Nerd Font](https://www.nerdfonts.com) (version 3) as your terminal's
  font. Over SSH that is the font of the terminal you type in, not of the server. Without
  one, the icons show as empty squares.
- **`none`** is for terminals that disagree with databasetui on how wide an emoji is: an
  icon that looks cut, overlaps its neighbour or leaves a gap. The buttons keep their plain
  Unicode symbols, whose width every terminal agrees on.

The buttons are drawn only with `mouse = true` and `buttons = true`; what each one does, and
its tooltip, is in [Mouse](../guides/mouse.md). The setting is read at startup: restart
databasetui after changing it.

On the first start, the [welcome screen](../getting-started/first-steps.md#the-welcome-screen)
draws the three sets side by side and writes the one you pick into `config.toml`.

An unknown value (`icons = "emojis"`, say) makes the file invalid, like any other bad value:
databasetui starts with the defaults and a warning in the status bar. If the icons look
wrong, see the [FAQ](../faq.md).
