# Security Policy

## Supported versions

DatabaseTUI is in early development. Only the latest commit on `main` receives
security fixes.

## Reporting a vulnerability

Please do not open a public issue for security problems. Report them privately
through [GitHub Security Advisories](https://github.com/brabao/DatabaseTUI/security/advisories/new).

Include a description, steps to reproduce and the affected version. You can
expect an acknowledgement within a few days. Credentials and connection data
must never appear in reports.

## Verifying a release binary

Each release has, per platform, `databasetui-<target>.tar.gz`, plus `SHA256SUMS` and
`install.sh`. They are built by `.github/workflows/release.yml` from the tagged commit,
and every archive (and `SHA256SUMS` and `install.sh`) has a signed build provenance
attestation.

- **Checksum: an intact download.** `SHA256SUMS` comes from the same release as the
  archive, so a matching hash shows the file was not corrupted or truncated on the way;
  it does not show who built it. `install.sh` does this check before installing and stops
  on a mismatch. By hand, taking only the line for that exact file name:

  ```sh
  awk '$2 == "databasetui-aarch64-apple-darwin.tar.gz"' SHA256SUMS | shasum -a 256 -c   # or sha256sum -c
  ```

- **Provenance: where it came from.** The attestation is signed through Sigstore with the
  identity of this repository's release workflow and records the tag and commit it was
  built from. Only version tags are attested, never branch builds. Verify it with the
  [GitHub CLI](https://cli.github.com), naming the release you downloaded (`vX.Y.Z`):

  ```sh
  gh attestation verify databasetui-aarch64-apple-darwin.tar.gz --repo brabao/DatabaseTUI \
    --source-ref refs/tags/vX.Y.Z \
    --signer-workflow brabao/DatabaseTUI/.github/workflows/release.yml
  ```

  A file that was not built by that workflow, in this repository, from that tag fails the
  check. The same works for `SHA256SUMS` and for `install.sh`, if you download it before
  running it.

The installer needs `curl` and only downloads over HTTPS (`--proto '=https'`, so a
redirect to plain HTTP fails), never runs `sudo`, and writes only the binary
into the directory you chose (`~/.local/bin` by default), through a temporary file that
is renamed into place. The macOS binaries are not signed or notarized by Apple; a file
downloaded with `curl` is not quarantined, so it opens without a Gatekeeper prompt.

## SSH tunnel model

- **The local end is private.** A tunnel is a Unix socket in a `0700` directory owned by
  the user (`$XDG_RUNTIME_DIR/databasetui/` or `<tmp>/databasetui-<uid>/`), the socket
  itself `0600`. databasetui refuses a directory that is not the user's or not `0700`. No TCP
  port is opened on the machine, so no other user or local process can use the tunnel.
- **A changed host key is never accepted.** If a name in `known_hosts` has only different
  keys, the connection fails with the file and line, in every `StrictHostKeyChecking`
  mode, without a question. Revoked keys fail too. An unknown key is shown with its
  fingerprint and trusted only when you press `y`; `Enter` never trusts it. If the key
  cannot be written, it is trusted for that run only.
- **Where secrets live.** SSH passwords and key passphrases follow the connection's `SSH
  secrets` mode: the system keyring (service `databasetui`, only for the last hop), memory
  until you quit, or nowhere. They are never written to `connections.toml`, the history,
  a log, a message or an environment variable, and are wiped from memory on a best-effort
  basis. A keyboard-interactive answer, such as a one-time code or a second factor, is
  never stored.
- **Keys and the agent.** databasetui reads private key files you point it to and talks to the
  agent in `SSH_AUTH_SOCK` (or `IdentityAgent`); it never adds keys to the agent
  (`AddKeysToAgent` is ignored) and never forwards it.
- **`ProxyCommand`** runs with `sh -c` the text of your own `~/.ssh/config`, as OpenSSH
  does; treat that file as code you run.
- **Test keys.** The keys in `tests/fixtures/ssh` are public test fixtures. Do not use
  them anywhere real.
