#!/usr/bin/env bash
# Runs the network integration tests (tests/net_*.rs) against the database
# and SSH servers of compose.yaml.
#
#   scripts/it.sh [--down] [service...]
#
# Starts the given services (all of them by default) and waits for their
# health checks, then runs the tests with DBTUI_IT=1. Tests only use the
# services named here (DBTUI_IT_SERVICES). The containers keep running for
# the next run unless --down is given (which also removes their volumes).
# Exits with the status of `cargo test`. Runs on bash 3.2 (macOS).
#
# `up --build` rebuilds the test images (the sshd one) on every run, so
# changes to tests/docker/sshd are picked up; unchanged layers come from the
# cache. The first time needs network access, to pull the base images and
# to install packages in the sshd image.
set -euo pipefail

usage() {
  sed -n '2,16p' "$0" | sed 's/^# \{0,1\}//'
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
  # Word splitting is fine: service names have no spaces.
  # shellcheck disable=SC2207
  services=($(docker compose config --services))
fi

if ! docker compose up -d --wait --build "${services[@]}"; then
  echo "it.sh: services did not become healthy; their logs follow" >&2
  docker compose logs --no-color --tail 100 "${services[@]}" >&2 || true
  exit 1
fi

status=0
DBTUI_IT=1 DBTUI_IT_SERVICES="${services[*]}" \
  cargo test --test 'net_*' -- --test-threads=4 || status=$?

if [ "$down" -eq 1 ]; then
  docker compose down -v
fi
exit "$status"
