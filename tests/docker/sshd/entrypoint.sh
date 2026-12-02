#!/bin/sh
# Installs the test-only keys mounted from tests/fixtures/ssh with the modes
# sshd demands (git keeps none), sets the password of `dbtui` from the
# compose config, then runs sshd in the foreground.
set -eu

install -m 600 /fixtures/ssh_host_ed25519_key /etc/ssh/ssh_host_ed25519_key
install -m 644 /fixtures/ssh_host_ed25519_key.pub /etc/ssh/ssh_host_ed25519_key.pub
install -o dbtui -g dbtui -m 600 /fixtures/id_ed25519.pub /home/dbtui/.ssh/authorized_keys

# The file holds the password's exact bytes (quotes, backslash and
# non-ASCII included, no newline): it reaches chpasswd untouched, which
# splits its line at the first `:` only.
{
  printf 'dbtui:'
  cat /run/dbtui-password
  printf '\n'
} | chpasswd -c sha512

exec /usr/sbin/sshd -D -e
