# M8 follow-ups (carry into later milestones)

These items came out of the M8 task reviews (polish: binary name, theme, remappable keys, resizable panels, mouse, Unicode, formatter and autocomplete fixes, EXPLAIN, startup, release) and the manual verification. None of them blocks M8. Known limitations that users can see are documented in the README ("Known limitations") and are not repeated here. The design's amendments (section 10) hold the rulings that changed the design. The items M8 closed from the M1, M2, M4 and M7 follow-ups are marked there.

## Deferred minors, by task
- **Task 2 (theme).** The `COLORTERM`/`TERM` glue in `main` has no test (`detect_modes` itself does). Theme warnings come in key order, not file order.
- **Task 5 (mouse, panels).** The Windows mouse commands (`EnableMouse`/`DisableMouse`) are unit-tested for their sequences only, never run on Windows. Clicks in modal lists assume one-line rows.
- **Task 6 (mouse, editor).** A drag after a double click extends by character, not by word as Neovim does. A `plan_flow` test failed once in a full `cargo test` run and did not reproduce in more than 40 parallel runs: a possible pre-existing timing flake, keep an eye on it.
- **Task 7 (Unicode).** The result grid, the completion popup, the status bar, the plan view and the modals still show raw invisible characters (they compute widths on their own). A selection that covers only an accent does not highlight the letter's cell.
- **Task 8 (formatter, autocomplete).** The guard still lets any lexer keyword change case anywhere, so it alone does not protect a MySQL table literally named like a keyword in an unusual position (the formatter is the line of defence). Cases that keep their case or break oddly, all pre-existing from M7 and safe (the case is kept):
  - PostgreSQL `ONLY` is never recased (`from only t`, `from t`, `only u`);
  - MySQL index hints recase only the second word (`use INDEX`, `force INDEX`), and `use index for join (i1)` after a table list breaks the line inside the hint;
  - `INTO outfile/dumpfile`, `tablesample`, `qualify`, `procedure` and `cross apply` keep lowercase; `asof`/`semi`/`anti join` read as an alias; `with ordinality` recases only `WITH`;
  - `UPDATE IGNORE t`, `UPDATE LOW_PRIORITY t` and `FROM ONLY t` read the modifier as the table name.
- **Task 10 (small items).** `FormattedSkipped` does not name the tab when the format was asked from a panel. A user key labelled `*` also triggers the help's general note about typing keys.
- **Task 11 (startup).** A panic in the snippets thread prints over the alternate screen, because the panic hook restores the terminal only for the main thread.
- **Task 12 (release).**
  - Pin the third-party actions in `release.yml` by commit SHA, and the Rust toolchain too (needs SHAs from other repositories; the plan said majors, like `ci.yml`).
  - A download truncated exactly after the `main` line of `install.sh` runs a default install (the same residual as rustup's installer).
  - `scripts/test-install.sh` now covers a member with a space and a hard-link member (M8, Task 13); the other refusals were there already.

## What the manual verification did not cover
Verified on Linux x86_64 with the release binary in tmux (see the commit body of `docs: M8 usage, architecture and follow-ups` for the list). Not covered:
- **The mouse in a real terminal.** Only raw SGR sequences written to the pane (clicks, a wheel step, a divider drag). Not tried: modifier clicks (`Shift`, `Ctrl`, `Alt` held), terminals that send other mouse protocols, `Shift`-drag to select text with the terminal, wheel acceleration, tmux's own mouse mode forwarding real events, and the macOS Option-click convention the README mentions.
- **`Ctrl+Alt+L`** works through tmux (`C-M-l`); terminals that send it as something else (some Windows and macOS terminals) were not tried, `Alt+Shift+F` is the documented alternative.
- **Windows** (the mouse, `%APPDATA%\databasetui`, the colors detection, no SSH tunnels) and **macOS** (the Library path, the case-only rename on a case-insensitive file system, the Keychain, the `x86_64` build under Rosetta): nothing was run there.
- **bsdtar and BSD userland** against `install.sh`: `scripts/test-install.sh` runs on `macos-latest` in CI only, the local runs were with dash and bash on Linux (GNU tar).
- **The release workflow.** The `attest` and `release` jobs have never run (they need a version tag, which the work forbids); the build matrix, the macOS builds, the Rosetta smoke test and the draft release are exercised only by the dry run in the PR. Check the first `v0.1.0` draft by hand before publishing: the four archives, `SHA256SUMS`, `install.sh`, the attestations (`gh attestation verify ... --source-ref refs/tags/v0.1.0 --signer-workflow brabao/DatabaseTUI/.github/workflows/release.yml`) and the notes.
- **The terminal's own behaviour** over SSH (the keyboard query after the first frame costs one round trip; measured only with a pty that answers at once or never).
- **MySQL and MariaDB** were not started for this pass (no driver changed in M8); only PostgreSQL 18 was used for the rerun-during-EXPLAIN check.

## Benchmarks at the end of M8 (release, glibc, this machine)
- `startup_bench`, 10 runs to the first frame: heavy profile min 11.9 / median 15.5 / max 19.5 ms (budget 200 ms); empty profile 3.2 / 3.5 / 15.2 ms; a silent terminal gets its first frame in 4.1 ms.
- `editor_bench`, 10,053 lines (988 KB): first sync 7.6 ms; per key median 43 microseconds, p99 89 microseconds.
- `format_bench`, 10,000 lines: width 120 best 41.3 / median 42.0 ms, width 40 41.3 / 42.3 ms, no limit 39.7 / 40.4 ms (budget 100 ms).
- musl with `mimalloc` (Task 12): formatter 38-45 ms, 39 microseconds per key.

## Future distribution channels
M8 ships GitHub Releases plus `install.sh`. Each channel below needs something only the maintainer can provide; none is started.
- **crates.io** (`cargo install databasetui`): an account and an API token (a trusted-publishing setup is better), an `exclude`/`include` list so the tests' fixtures and Docker files do not ship, and the metadata (`description`, `repository`, `keywords`, `categories`, `readme`) checked with `cargo publish --dry-run`. The name `databasetui` must be free. A release job would run `cargo publish --locked` with the token as a secret.
- **Homebrew tap** (`brew install brabao/tap/databasetui`): a `brabao/homebrew-tap` repository and a formula that points at the release archives and their SHA-256 (the names carry no version, so the formula carries the tag). Updating it on release needs a fine-grained token for the tap or `brew bump-formula-pr`. Optionally `homebrew-core` later, which has its own notability rules and builds from source.
- **AUR `databasetui-bin`**: an AUR account, an SSH key registered there, and a `PKGBUILD` that downloads the Linux archive and checks its checksum; the `.SRCINFO` is regenerated on each version (`makepkg --printsrcinfo`) and pushed to the AUR git repository (a secret SSH key if automated). A `databasetui` source package could follow.
- **`.deb` and `.rpm` packages**: built with `cargo-deb` and `cargo-generate-rpm` (or `fpm`) from the static binary, attached to the release; no account needed, but the packages should be signed (a GPG key kept as a secret) and need the maintainer metadata, the license files and a man page decision.
- **apt and COPR repositories** (`apt install`, `dnf copr enable`): an apt repository needs hosting (GitHub Pages or an object store), the repository metadata (`reprepro` or `aptly`) and a GPG signing key whose public half users install; COPR needs a Fedora account and the `.spec`, and builds from source or from the static binary. Both only make sense after the `.deb`/`.rpm` packages exist.
- **Also open:** a `winget` or Scoop manifest and a Windows build in the release matrix (the app builds there, the mouse and colors are untested, SSH tunnels are not available).
