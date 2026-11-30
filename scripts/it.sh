#!/usr/bin/env bash
# Runs the network integration tests (tests/net_*.rs) against the database
# servers of compose.yaml.
#
#   scripts/it.sh [--down] [service...]
#
# Starts the given services (all of them by default) and waits for their
# health checks, then runs the tests with DBTUI_IT=1. Tests only use the
# services named here (DBTUI_IT_SERVICES). The containers keep running for
# the next run unless --down is given. Exits with the status of `cargo test`.
set -euo pipefail

usage() {
  sed -n '2,10p' "$0" | sed 's/^# \{0,1\}//'
}

down=0
services=()
for arg in "$@"; do
  case "$arg" in
    --down) down=1 ;;
    -h | --help)
      usage
      exit 0
      ;;
    -*)
      echo "unknown option: $arg" >&2
      usage >&2
      exit 2
      ;;
    *) services+=("$arg") ;;
  esac
done

cd "$(dirname "$0")/.."

if [ ${#services[@]} -eq 0 ]; then
  mapfile -t services < <(docker compose config --services)
fi

docker compose up -d --wait "${services[@]}"

status=0
DBTUI_IT=1 DBTUI_IT_SERVICES="${services[*]}" \
  cargo test --test 'net_*' -- --test-threads=4 || status=$?

if [ "$down" -eq 1 ]; then
  docker compose down
fi
exit "$status"
