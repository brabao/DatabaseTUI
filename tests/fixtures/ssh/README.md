# Test-only SSH keys

**These keys are for the integration tests only. They are public (committed
to this repository) and protect nothing. Never use them, or trust them,
anywhere else.**

- `ssh_host_ed25519_key` (+ `.pub`): the host key of the `ssh-bastion` and
  `ssh-inner` test servers of `compose.yaml`. It is fixed so that a restarted
  server keeps its key (a new one would be a changed host key).
- `id_ed25519` (+ `.pub`): the key of user `dbtui` on those servers
  (`authorized_keys`), used by `tests/net_ssh.rs`.

Git does not keep file modes, so the servers install the keys with the modes
`sshd` demands (`tests/docker/sshd/entrypoint.sh`), and the tests copy the
user key to a private file before using it.
