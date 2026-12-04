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
