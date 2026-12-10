---
title: Installation
description: Install databasetui with the one-line installer, verify a release, build from source, use it on Android with Termux, or uninstall it.
---

This page covers every way to get `databasetui` onto a machine: the installer, updates,
checking where a release came from, building from source, Android (Termux) and uninstalling.

## Install

Prebuilt binaries for Linux (x86_64 and aarch64, static, any distribution) and macOS
(Apple silicon and Intel) are on the [releases page](https://github.com/brabao/DatabaseTUI/releases).
The installer picks the one for your machine, checks its SHA-256 and copies `databasetui`
into `~/.local/bin`:

```sh
curl -fsSL https://github.com/brabao/DatabaseTUI/releases/latest/download/install.sh | sh
# a given release, another directory:
curl -fsSL https://github.com/brabao/DatabaseTUI/releases/latest/download/install.sh | sh -s -- --version v0.10.0 --to ~/bin
```

- `--to DIR` (or `DATABASETUI_INSTALL_DIR=DIR`) installs somewhere else; the directory is
  created if needed. `--version vX.Y.Z` picks a release; `--help` lists everything.
- It needs `curl` and downloads only over HTTPS (a redirect to plain HTTP is refused),
  never uses `sudo` and writes nothing outside that directory. If the directory is not in
  your `PATH`, it prints the line to add.
- To read the script first: download `install.sh`, read it, then run `sh install.sh`.

## Updates

The TUI keeps itself up to date. A few seconds after it opens, and every six hours while it
stays open, it asks GitHub for the latest release (at most once an hour across every
copy you open). When there is a newer one, it downloads it in the background, checks it the
way the installer does (SHA-256 against the release's `SHA256SUMS`, only the expected files
in the archive, and the new binary must run and report the new version) and puts it in place
of the binary you are running, in the same folder. The status bar then says
`databasetui X.Y.Z installed — restart to use the new version`, and `↑ X.Y.Z · restart`
stays on its right side: the copy that is open keeps working, and the next start is the new
version. A failed check or download shows nothing; the next check tries again.

To update right away, or from a script:

```sh
databasetui update          # install the latest release over this copy
databasetui update --check  # only say whether there is a newer one
```

- `updates = "notify"` in [config.toml](../reference/config.md) only tells you that a new
  release exists; `updates = "off"` never checks. `databasetui update` works either way.
- A copy installed with `cargo install` is never replaced (cargo keeps track of it): the
  status bar shows the `cargo install` line to run instead.
- If the binary's folder is not writable (for example `/usr/local/bin` installed by root),
  nothing is downloaded: the status bar says so, and `databasetui update` run as the
  folder's owner installs the new release.
- The CLI commands and the MCP server never check, so their output stays the same for
  scripts and agents.

## Verify a release

The checksum catches a corrupted download; it does not prove where the file came from.
Every archive has a signed build provenance attestation that ties it to this repository's
release workflow and the release's tag. To check it, download the archive and verify it
with the [GitHub CLI](https://cli.github.com), naming the release (here `v0.10.0`):

```sh
gh attestation verify databasetui-x86_64-unknown-linux-musl.tar.gz --repo brabao/DatabaseTUI \
  --source-ref refs/tags/v0.10.0 \
  --signer-workflow brabao/DatabaseTUI/.github/workflows/release.yml
```

The archive names are `databasetui-<target>.tar.gz`, with `<target>` one of
`x86_64-unknown-linux-musl`, `aarch64-unknown-linux-musl`, `aarch64-apple-darwin` and
`x86_64-apple-darwin`; each holds the binary, the licenses, the README and the changelog.
See [SECURITY.md](../../../SECURITY.md#verifying-a-release-binary) for checking a binary by hand.

## From source

From source, with Rust 1.94 or newer (the binary goes to `~/.cargo/bin`):

```sh
cargo install --locked --git https://github.com/brabao/DatabaseTUI
```

## Android (Termux)

databasetui runs in [Termux](https://termux.dev) on Android; it was installed and used on a
Galaxy Tab S7. Install `curl` and run the same one-line installer; it picks the
`aarch64-unknown-linux-musl` build:

```sh
pkg install curl
curl -fsSL https://github.com/brabao/DatabaseTUI/releases/latest/download/install.sh | sh
```

The binary goes to `~/.local/bin`. If `databasetui --version` says the command is not found,
that folder is not in the `PATH`: add it to `~/.bashrc` and reload the file:

```sh
echo 'export PATH="$HOME/.local/bin:$PATH"' >> ~/.bashrc
source ~/.bashrc
databasetui --version
```

A few things behave differently without a desktop around:

- **Keys.** The editor and the panels use `F1` to `F12` and `Ctrl` combinations (see the
  [shortcuts](../reference/shortcuts.md)). A physical keyboard or the extra keys row of Termux
  gives access to them.
- **Passwords.** With no usable keyring, databasetui says so once per run and keeps passwords
  in memory only: they are asked for again the next time you start it. See
  [Connections](../guides/connections.md#passwords).
- **Clipboard.** With `clipboard = "auto"`, a copy always fills databasetui's internal
  clipboard and sends an OSC 52 sequence to the terminal; it also fills the system clipboard
  only when a local desktop clipboard is available. See the
  [configuration reference](../reference/config.md).

## Uninstall

To uninstall, delete the binary (`rm ~/.local/bin/databasetui`, or
`cargo uninstall databasetui`). Your settings, connections and SQL files stay in the
folders that `databasetui --help` lists (see [Files and data](../reference/files-and-data.md));
delete them too to remove everything.

Next: [First steps](first-steps.md).
