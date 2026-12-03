# M5 follow-ups (carry into later milestones)

These items came out of the M5 task reviews (SSH tunnel). None of them blocks M5. Line numbers are hints; most items name the module to look in.

## Check first
- **Non-unix stubs** of the tunnel never compile in CI (Linux and macOS only), and the macOS `kill -0` liveness path is only covered by the CI macOS job.

## Tooling
~~- `scripts/it.sh` runs `docker compose up -d --wait` without `--build`, so a stale local `dbtui-test-sshd` image survives a change to `tests/docker/sshd`. Add `--build` (it needs network the first time and the layer cache afterwards), and make `ssh-bastion` / `ssh-inner` stop sharing one `build` + `image` (possible parallel build race).~~ **Resolved in M6:** `it.sh` passes `--build`; only `ssh-bastion` builds the image and `ssh-inner` reuses it.
~~- `sha2 0.11.2` is yanked in `Cargo.lock` (pre-existing).~~ **Resolved in M6:** bumped to 0.11.3.

## SSH config (`src/ssh/config`)
- `%C` in `UserKnownHostsFile` is a config error (needs a hash); `%k` and `%j` are implemented.
- A `$` before `%` expands twice; `~` in a system `Include` warns instead of being rejected; `ProxyJump gw:%p` errors because it is validated before expansion; lines that do not win are not expansion-checked.
- ~~The uid comes from a temp file; prefer `/proc/self` on Linux. The `from_process` test reads the real environment.~~ **Resolved in M6:** on Linux the uid is the owner of `/proc/self`, and the "creates no file" test goes through `SshEnv::from_vars` with given variables and a given temporary directory. The doc says `Host` matching is case-insensitive in a way that differs from OpenSSH (it does not).

## Startup (without SSH)
~~- `Tunnels::new` creates the runtime socket directory and clears leftovers, and `SshEnv::from_process` creates a temp file to learn the uid, even for users who never use SSH: make both lazy.~~ **Resolved in M6:** the socket folder and the uid are found when the first tunnel needs them.

## Host keys (`src/ssh/known_hosts.rs`)
- Tests to add: file 1 differs and file 2 matches gives `Trusted`; a malformed `|1|` line.
- A non-UTF-8 host field skips the line; lines split on every ASCII whitespace.
- `save_to` is an empty string with `UserKnownHostsFile none`; make it an `Option` for the UI.

## Authentication (`src/ssh/auth`, `src/ssh/keys.rs`)
- A keyring lookup error is dropped silently (add a warning).
- A one-time code asked behind a keyboard-interactive prompt that reads `Password:` is classified as a password and stored (heuristic limit, design §6.6).
- Any russh error after a host-key prompt becomes `ServerGaveUp`; a refusal followed by a hang-up after a new prompt does too (accepted narrow race).
- Encrypted keys prompt for the passphrase before the server's `PK_OK` probe (a known limitation unless russh can probe).
- A failed decrypt of an encrypted PKCS#8 key counts as a wrong passphrase.

## Tunnel (`src/ssh/tunnel`)
- No dedicated test that `shutdown` awaits tunnels that are closing.
- A lease taken right after the server was killed, before the client reads the disconnect, can get a dying tunnel (unavoidable without a round trip).
- The non-unix `make_dir` error kind.
- `connect_failed_through` may attach another connection's forward failure (rare race).

## Secrets (`src/secrets`)
- `forget_scope` stops at the first delete error; it should try them all.
- A timed-out keyring write that lands after a later forget survives it (delete after set when `keyring_unavailable`). This is what remains of the M4 item.
- The generation counter is shared: an SSH-only edit discards a pending database `verify_then_store`. Document it in the rustdoc.
- An empty SSH secret in a record is accepted as `Some("")`.
- `ssh_memory` is never pruned for owners that no longer exist.

## UI
~~- Tunnel warnings show in the status bar (cleared by the next key); an Output entry would persist them.~~ **Resolved in M6:** a new tunnel's login and `ssh_config` warnings are Output entries (`warning` status); the status bar keeps a short summary.
- `ForwardRefused` has no hop prefix, and a generic channel close is filed as `ForwardRefused`.
- After a decline, a later failure of the same login reads as `Declined`; F9 matches a question by its hop label, so two concurrent logins to the same hop are ambiguous.
- `cut` in `ui/modal.rs` may duplicate a truncation helper.
- Connection form: a stale preview stays until the new answer arrives; the `*_from_config` inference; the SSH port error reuses `FormPortInvalid` without moving focus; snapshots carry `assertion_line` headers; `body_rows` is large; the position of the up/down markers at narrow widths.
