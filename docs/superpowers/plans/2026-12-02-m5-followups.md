# M5 follow-ups (carry into later milestones)

These items came out of the M5 task reviews (SSH tunnel). None of them blocks M5. Line numbers are hints; most items name the module to look in.

## Check first
- **Flaky test.** `app_flow::commit_waits_for_the_running_statement` failed once during Task 10; it has not been reproduced.
- **Keepalive.** The tunnel's keepalive (30 s x 3, from `client_config` in `src/ssh/hop`) is not derived from `ServerAliveInterval` / `ServerAliveCountMax` of the resolved host; confirm what the client really sends.
- **Non-unix stubs** of the tunnel never compile in CI (Linux and macOS only), and the macOS `kill -0` liveness path is only covered by the CI macOS job.

## Tooling
- `scripts/it.sh` runs `docker compose up -d --wait` without `--build`, so a stale local `dbtui-test-sshd` image survives a change to `tests/docker/sshd`. Add `--build` (it needs network the first time and the layer cache afterwards), and make `ssh-bastion` / `ssh-inner` stop sharing one `build` + `image` (possible parallel build race).
- `sha2 0.11.2` is yanked in `Cargo.lock` (pre-existing).

## SSH config (`src/ssh/config`)
- `%C` in `UserKnownHostsFile` is a config error (needs a hash); `%k` and `%j` are implemented.
- A `$` before `%` expands twice; `~` in a system `Include` warns instead of being rejected; `ProxyJump gw:%p` errors because it is validated before expansion; lines that do not win are not expansion-checked.
- The uid comes from a temp file; prefer `/proc/self` on Linux. The `from_process` test reads the real environment. The doc says `Host` matching is case-insensitive in a way that differs from OpenSSH (it does not).
- An unsupported `Match` criterion (`exec`) turns the block off and may drop a `ProxyJump`; there is only a warning, and config warnings are visible only in Test connection and the form preview.

## Host keys (`src/ssh/known_hosts.rs`)
- Tests to add: file 1 differs and file 2 matches gives `Trusted`; a malformed `|1|` line.
- A non-UTF-8 host field skips the line; lines split on every ASCII whitespace.
- `save_to` is an empty string with `UserKnownHostsFile none`; make it an `Option` for the UI.

## Authentication (`src/ssh/auth`, `src/ssh/keys.rs`)
- A keyring lookup error is dropped silently (add a warning).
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
- `ForwardRefused` has no hop prefix, and a generic channel close is filed as `ForwardRefused`.
- After a decline, a later failure of the same login reads as `Declined`; F9 matches a question by its hop label, so two concurrent logins to the same hop are ambiguous.
- `ui/modal.rs` is about 4.1k lines; move the SSH dialogs to `ui::modal::ssh`. `cut` may duplicate a truncation helper.
- Connection form: a stale preview stays until the new answer arrives; the `*_from_config` inference; the SSH port error reuses `FormPortInvalid` without moving focus; snapshots carry `assertion_line` headers; `body_rows` is large; the position of the up/down markers at narrow widths.
