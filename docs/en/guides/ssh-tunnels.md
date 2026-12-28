---
title: SSH tunnels
description: Reach a database through a bastion host with the built-in SSH client.
---

Turn on an SSH tunnel in the connection form to reach a database that only a bastion host can see. This page covers `~/.ssh/config` support, authentication, host keys, secrets and what is not supported.

![Opening an SSH tunnel through a bastion](../../media/ssh-tunnel.gif)

Turn on **SSH tunnel** in the connection form (PostgreSQL, MySQL, MariaDB and MongoDB;
SQLite is a local file) to reach a database that only a bastion host can see. databasetui opens the SSH
connection itself, in the background (no `ssh` binary is needed, except for a
`ProxyCommand`), and the database driver talks to a private Unix socket that the tunnel
forwards to the database host and port of the form. For MongoDB it is a port of `127.0.0.1`
in place of the socket, with a random user and password of its own. The tunnel is shared by every tab and
session of the same saved connection and closes after about a minute without use.

In `connections.toml` the tunnel is a sub-table of the connection:

```toml
[[connection]]
id = "orders"
name = "orders"
kind = "postgres"
host = "db.internal"        # the database host, as seen from the bastion
port = 5432
user = "app"

[connection.ssh]
host = "bastion-prod"       # an alias of ~/.ssh/config, or a host name / IP
# user = "me"               # optional: overrides ~/.ssh/config
# port = 22022
# identity_file = "~/.ssh/id_ed25519"
secrets = "keyring"         # keyring | ask | none (SSH passwords and passphrases)
```

## Precedence

Precedence, as in `ssh -l user -p port -i key alias`: a field filled in the form, then
`~/.ssh/config`, then `/etc/ssh/ssh_config`, then OpenSSH's defaults (port 22, your local
user, `~/.ssh/id_{rsa,ecdsa,ecdsa_sk,ed25519,ed25519_sk}`). A key given in the form is
tried before the `IdentityFile` lines. The form shows what `~/.ssh/config` gives for each
empty field, and the jump hosts, while you type. The config is read again for every new
tunnel, so editing it needs no restart.

## LocalForward

If the alias has a `LocalForward 33306 db.internal:3306`, the form
offers its target as Host and Port of the database (once, until you change them), because
that is the address the bastion sees. The forward itself is never opened.

## What is read from `~/.ssh/config`

`Host` patterns (`*`, `?`, `!`), `Match` with
`all`, `host`, `originalhost`, `user` and `localuser` (`final` and `canonical` count as
true), `Include` (globs, up to 16 levels) and the tokens `%%`, `%h`, `%p`, `%r`, `%u`,
`%n`, `%d`, `%l`, `%L`, `%i`, `%k` and `%j` where OpenSSH accepts them, plus `~` and
`${VAR}`. The first value wins; `IdentityFile` and `CertificateFile` accumulate.

| Group | Keywords |
|---|---|
| Destination | `HostName`, `Port`, `User`, `HostKeyAlias` |
| Keys | `IdentityFile`, `CertificateFile`, `IdentitiesOnly`, `IdentityAgent`, `AddKeysToAgent` (ignored: databasetui never adds keys to the agent) |
| Methods | `PubkeyAuthentication`, `KbdInteractiveAuthentication`, `PasswordAuthentication`, `PreferredAuthentications`, `BatchMode`, `NumberOfPasswordPrompts` |
| Jumps | `ProxyJump` (a chain, `user@host:port`, or `none`), `ProxyCommand` (run with `sh -c`; `none` turns it off) |
| Host keys | `UserKnownHostsFile`, `GlobalKnownHostsFile`, `StrictHostKeyChecking`, `HashKnownHosts` |
| Timing | `ConnectTimeout`, `ServerAliveInterval`, `ServerAliveCountMax` |
| Form | `LocalForward` (only to suggest the database host and port) |

Other keywords are ignored. Keywords that would change the behaviour and are not
supported (`ControlMaster`, `ControlPath`, `ProxyUseFdpass`, `CanonicalizeHostname`) show
up as warnings under the fields and in the result of Test connection. `RevokedHostKeys` and
`KnownHostsCommand` decide whether a host key is trusted, so with any value but `none` the
connection is refused (they are not supported yet). A `Match` block with an unsupported
criterion (`exec`, `localnetwork`, `tagged`) is skipped, which can drop a `ProxyJump`; a
warning says so. Warnings of a tunnel that was just established (these, and the logins':
agent unreachable, key file missing, `known_hosts` not writable) also show once in the
status bar when you connect.

## Authentication

Methods are tried in the order OpenSSH would, honouring
`PreferredAuthentications`: your **ssh-agent** (`SSH_AUTH_SOCK`, or `IdentityAgent`), then
**key files** (ed25519, ECDSA and RSA; OpenSSH and PKCS#8 formats; with
certificates), then **password**, then **keyboard-interactive**. A key protected by a
passphrase and not in the agent asks for it in a dialog; a password, a passphrase or a
keyboard-interactive question (a one-time code, for example) is asked the same way, with
the server's own text, and a wrong answer asks again (`The previous answer was refused`).
Several factors in a row (key, then a code) work.

## Host keys

databasetui reads the same `known_hosts` files as OpenSSH (`UserKnownHostsFile`
and `GlobalKnownHostsFile`; hashed names and `@revoked` are understood; `@cert-authority`
lines are not). An unknown host opens a dialog with the host, the algorithm and the
fingerprint, and the file the key would go to: `y` trusts the key and writes it to the
first `UserKnownHostsFile`, `n` or `Esc` refuses; `Enter` does nothing on purpose. With
`StrictHostKeyChecking yes` an unknown host is an error, and with `accept-new` or `no` it
is written without asking. **A host key that changed is always an error** (with the
OpenSSH-style warning and the file and line to fix), in every mode and with no question.
If the key cannot be written, it is trusted for this run only, and the message says why.

## Secrets

Like database passwords, SSH passwords and key passphrases follow the
**SSH secrets** setting: `keyring` saves what you typed once it worked (in the system
keyring, under the service `databasetui`, only for the last hop of the chain), `ask` keeps
it in memory until you quit, and `none` never keeps it. Keyboard-interactive answers
(one-time codes) are never stored. Nothing is written to `connections.toml`.

## Test connection

Test connection (`Ctrl+T`) opens a separate tunnel, checks that the bastion can open
the database host and port, connects to the database and reports
`SSH ok: <host> (<algorithm>) · <product> <version>`, so a failure says which step failed.
If the tunnel drops while connected, the tab says `SSH tunnel dropped` and the next run
reconnects it.

## Not supported

Windows; Kerberos/GSSAPI; `@cert-authority` in `known_hosts`; FIDO
(`sk-*`) keys outside the agent and DSA keys; reusing OpenSSH's `ControlMaster`; agent
forwarding, `RemoteForward`, `DynamicForward`; `Match exec`, `localnetwork` and `tagged`,
and host name canonicalization; pasting an `ssh …` command or an `ssh://` URL.
