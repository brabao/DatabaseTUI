#!/usr/bin/env bash
# Captures real EXPLAIN outputs into tests/fixtures/plan/<server>/.
#
#   scripts/capture-plans.sh [service...]
#
# Services: pg13 pg18 mysql80 mysql84 mariadb106 mariadb114 sqlite
# (all by default). Starts the compose.yaml services, loads schema.sql and
# data.<dialect>.sql, then writes each query's plan with the container's own
# client (psql -At, mysql -N -r, mariadb -N -r), so a file is the raw text of
# the single result cell, without its final newline. SQLite goes through the
# ignored `capture_sqlite_plans` test. ANALYZE of the `update` query runs in a
# transaction that is rolled back. Runs on bash 3.2.
set -euo pipefail
cd "$(dirname "$0")/.."

dir=tests/fixtures/plan
queries="join aggregate_sort subquery cte union in_subquery update"
password=$'p@ss:w/ord ção"\'\\'

services=("$@")
if [ ${#services[@]} -eq 0 ]; then
  services=(pg13 pg18 mysql80 mysql84 mariadb106 mariadb114 sqlite)
fi

# run_sql <service>: runs the SQL on stdin with the service's own client.
run_sql() {
  local svc=$1
  case "$svc" in
    pg*) docker compose exec -T "$svc" psql -q -At -v ON_ERROR_STOP=1 -U dbtui -d dbtui ;;
    mysql*) docker compose exec -T -e MYSQL_PWD="$password" "$svc" mysql -N -r -udbtui dbtui ;;
    mariadb*) docker compose exec -T -e MYSQL_PWD="$password" "$svc" mariadb -N -r -udbtui dbtui ;;
  esac
}

load() {
  local svc=$1 data=mysql
  case "$svc" in pg*) data=pg ;; esac
  {
    # MySQL and MariaDB cap recursive CTEs at 1000 iterations by default.
    case "$svc" in
      mysql*) echo "SET SESSION cte_max_recursion_depth = 5000;" ;;
      mariadb*) echo "SET SESSION max_recursive_iterations = 5000;" ;;
    esac
    cat "$dir/schema.sql" "$dir/data.$data.sql"
  } | run_sql "$svc" >/dev/null 2>&1
  case "$svc" in
    mysql* | mariadb*) echo "ANALYZE TABLE customers, orders, order_items;" | run_sql "$svc" >/dev/null ;;
  esac
}

capture() { # <service> <query> <kind: estimate|analyze>
  local svc=$1 q=$2 kind=$3 sql prefix ext=json out
  sql=$(cat "$dir/queries/$q.sql")
  case "$svc" in
    pg*)
      if [ "$kind" = analyze ]; then prefix="EXPLAIN (ANALYZE, BUFFERS, FORMAT JSON) "; else prefix="EXPLAIN (FORMAT JSON) "; fi ;;
    mysql*)
      ext=txt
      if [ "$kind" = analyze ]; then prefix="EXPLAIN ANALYZE "; else prefix="EXPLAIN FORMAT=TREE "; fi ;;
    mariadb*)
      if [ "$kind" = analyze ]; then prefix="ANALYZE FORMAT=JSON "; else prefix="EXPLAIN FORMAT=JSON "; fi ;;
  esac
  local script="$prefix$sql;"
  if [ "$kind" = analyze ]; then
    case "$svc" in
      pg*) script="BEGIN; $script ROLLBACK;" ;;
      *) script="START TRANSACTION; $script ROLLBACK;" ;;
    esac
  fi
  local base="$dir/$svc/$q.$kind"
  rm -f "$base".json "$base".txt "$base".error.txt
  local err
  err=$(mktemp)
  if out=$(printf '%s\n' "$script" | run_sql "$svc" 2>"$err"); then
    printf '%s' "$out" >"$base.$ext"
  else
    # mysql prefixes its error with a password warning; keep only the error.
    grep -v 'Using a password on the command line' "$err" >"$base.error.txt" || true
    echo "capture-plans: $svc $q.$kind failed (stored as .error.txt)" >&2
  fi
  rm -f "$err"
}

for svc in "${services[@]}"; do
  if [ "$svc" = sqlite ]; then
    cargo test --test sqlite_driver capture_sqlite_plans -- --ignored
    continue
  fi
  docker compose up -d --wait "$svc"
  mkdir -p "$dir/$svc"
  load "$svc"
  for q in $queries; do
    capture "$svc" "$q" estimate
    capture "$svc" "$q" analyze
  done
  echo "$svc: captured"
done
