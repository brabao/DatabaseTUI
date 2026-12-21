#!/usr/bin/env bash
# Records the VHS demos of demos/*.tape into docs/media/ (GIF, PNG) and
# site/public/media/ (WebM, MP4). See demos/README.md.
# Usage: scripts/demos.sh [name…]   (no names: every demo)
#
# Each tape runs databasetui in a fresh demo home, a copy of demos/home at
# /tmp/demo (DEMO_HOME overrides it; paths show in the recordings) that
# DATABASETUI_HOME and HOME point at, so nothing of the real user is read or
# written. A tape with `# needs: pg18` gets the `pg18` service of
# compose.yaml, seeded with demos/seed/postgres.sql, and one with
# `# needs: ssh` also `ssh-bastion`. A tape with `# needs: mongo` gets
# `mongo60`, seeded with demos/seed/mongo.js. The services this script
# started are taken down at the end. A tape with
# `# needs: ai` also gets demos/seed/ai.sql (dropped again after it, with
# demos/seed/ai-drop.sql) and the replay server of demos/ai_replay.py playing
# demos/ai/index-advice.json, which the binary reaches through
# DATABASETUI_DEMO_AI_URL (the `demo` feature) with a fake API key.
set -euo pipefail

cd "$(dirname "$0")/.."
root=$PWD

for tool in vhs ttyd ffmpeg python3; do
  command -v "$tool" >/dev/null || { echo "error: $tool not found (see demos/README.md)" >&2; exit 1; }
done

names=("$@")
if [ ${#names[@]} -eq 0 ]; then
  for tape in demos/*.tape; do names+=("$(basename "$tape" .tape)"); done
fi
tapes=()
for name in "${names[@]}"; do
  [ -f "demos/$name.tape" ] || { echo "error: no demos/$name.tape" >&2; exit 2; }
  tapes+=("demos/$name.tape")
done

vhs validate "${tapes[@]}" >/dev/null
cargo build --release --features demo
mkdir -p docs/media site/public/media

home=${DEMO_HOME:-/tmp/demo}
marker=.databasetui-demo-home
if [ -e "$home" ] && [ ! -e "$home/$marker" ]; then
  echo "error: $home exists and is not a demo home; set DEMO_HOME" >&2
  exit 1
fi

work=$(mktemp -d)
started=()
replay_pid=
ai_seeded=
psql_dbtui() { docker compose exec -T pg18 psql -q -v ON_ERROR_STOP=1 -U dbtui dbtui; }
stop_ai() {
  if [ -n "$replay_pid" ]; then
    kill "$replay_pid" 2>/dev/null || true
    wait "$replay_pid" 2>/dev/null || true
    replay_pid=
  fi
  if [ -n "$ai_seeded" ]; then
    psql_dbtui <demos/seed/ai-drop.sql || true
    ai_seeded=
  fi
}
cleanup() {
  stop_ai
  if [ ${#started[@]} -gt 0 ]; then
    docker compose down "${started[@]}" >/dev/null 2>&1 || true
  fi
  rm -rf "$work" "$home"
}
trap cleanup EXIT

# The services the tapes need: pg18 for `pg18`, `ssh` and `ai`, ssh-bastion only for
# `ssh`, mongo60 for `mongo`.
services=()
grep -qE '^# needs: (pg18|ssh|ai)' "${tapes[@]}" && services+=(pg18)
grep -q '^# needs: ssh' "${tapes[@]}" && services+=(ssh-bastion)
grep -q '^# needs: mongo' "${tapes[@]}" && services+=(mongo60)
if [ ${#services[@]} -gt 0 ]; then
  running=$(docker compose ps --status running --services)
  for service in "${services[@]}"; do
    grep -qx "$service" <<<"$running" || started+=("$service")
  done
  docker compose up -d --wait "${services[@]}"
  if [[ " ${services[*]} " == *" pg18 "* ]]; then
    psql_dbtui <demos/seed/postgres.sql
  fi
  if [[ " ${services[*]} " == *" mongo60 "* ]]; then
    # --eval, not stdin: piped in, mongosh runs it as a session that echoes every
    # line and ends with status 0 after an error.
    docker compose exec -T mongo60 mongosh --quiet shop --eval "$(<demos/seed/mongo.js)" >/dev/null
  fi
fi

# The AI demo's data and replay server, for one tape; prints the env of vhs.
start_ai() {
  psql_dbtui <demos/seed/ai.sql
  ai_seeded=1
  local port
  port=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
  : >"$work/ai-replay.log"
  python3 demos/ai_replay.py demos/ai/index-advice.json --port "$port" \
    --log "$work/ai-replay.log" >"$work/ai-replay.out" 2>&1 &
  replay_pid=$!
  # The whole line: "Address already in use" contains "ready".
  for _ in $(seq 50); do
    grep -qx ready "$work/ai-replay.out" && break
    kill -0 "$replay_pid" 2>/dev/null || break
    sleep 0.1
  done
  if ! grep -qx ready "$work/ai-replay.out" || ! kill -0 "$replay_pid" 2>/dev/null; then
    echo "error: the AI replay server did not start:" >&2
    cat "$work/ai-replay.out" >&2
    exit 1
  fi
  ai_env=(DATABASETUI_DEMO_AI_URL="http://127.0.0.1:$port" ANTHROPIC_API_KEY=demo-not-a-real-key)
}

# `databasetui` on the tapes' PATH: the release binary behind demos/keys.py
# (the keys VHS cannot type: function keys, mouse), with HOME at the demo home
# and none of the user's SSH agent, desktop session or locale.
mkdir -p "$work/bin"
{
  echo '#!/bin/sh'
  # The wrapper expands $DATABASETUI_HOME when it runs, not here.
  # shellcheck disable=SC2016
  echo 'export HOME="$DATABASETUI_HOME" USER=demo LOGNAME=demo LANG=C.UTF-8'
  echo 'unset SSH_AUTH_SOCK DBUS_SESSION_BUS_ADDRESS DISPLAY WAYLAND_DISPLAY LC_ALL'
  echo 'unset XDG_CONFIG_HOME XDG_DATA_HOME XDG_RUNTIME_DIR'
  echo "exec python3 '$root/demos/keys.py' '$root/target/release/databasetui' \"\$@\""
} >"$work/bin/databasetui"
chmod +x "$work/bin/databasetui"
# `agent` for demos/mcp.tape: the demo MCP client (demos/mcp_agent.py) playing
# demos/mcp/orders.json against the release binary's `mcp --write`, started directly:
# MCP needs plain pipes, not the pseudo-terminal of the wrapper above.
{
  echo '#!/bin/sh'
  # shellcheck disable=SC2016
  echo 'export HOME="$DATABASETUI_HOME" USER=demo LOGNAME=demo LANG=C.UTF-8'
  echo "exec python3 '$root/demos/mcp_agent.py' '$root/demos/mcp/orders.json' -- '$root/target/release/databasetui' mcp --write"
} >"$work/bin/agent"
chmod +x "$work/bin/agent"

for name in "${names[@]}"; do
  rm -rf "$home"
  cp -R demos/home "$home"
  touch "$home/$marker"
  sed "s|@DEMO@|$home|g" demos/home/config/connections.toml >"$home/config/connections.toml"
  scripts/demo-db.sh "$home/shop.db" >/dev/null
  chmod 700 "$home/.ssh"
  chmod 600 "$home/.ssh/config"
  install -m 600 tests/fixtures/ssh/id_ed25519 "$home/.ssh/id_ed25519"
  echo "recording $name"
  ai_env=()
  if grep -q '^# needs: ai' "demos/$name.tape"; then start_ai; fi
  env "${ai_env[@]}" PATH="$work/bin:$PATH" DATABASETUI_HOME="$home" COLORTERM=truecolor \
    vhs "demos/$name.tape"
  if [ ${#ai_env[@]} -gt 0 ]; then
    stop_ai
    if grep -q '^rejected' "$work/ai-replay.log"; then
      echo "error: the AI replay server rejected a request of $name:" >&2
      tail -n 5 "$work/ai-replay.log" >&2
      exit 1
    fi
    # Every scripted reply was served: a tape whose sleeps ended the recording early
    # would otherwise pass with half a conversation.
    replies=$(python3 -c 'import json, sys; print(len(json.load(open(sys.argv[1]))["replies"]))' \
      demos/ai/index-advice.json)
    accepted=$(grep -c '^request [0-9]*: accepted' "$work/ai-replay.log" || true)
    if [ "$accepted" != "$replies" ]; then
      echo "error: the AI replay server served $accepted of $replies replies in $name" >&2
      exit 1
    fi
  fi
  # The still to 256 colors (a terminal screen has fewer): less than half the size.
  ffmpeg -loglevel error -y -i "docs/media/$name.png" -frames:v 1 \
    -vf 'split[a][b];[a]palettegen=max_colors=256:stats_mode=single[p];[b][p]paletteuse=dither=none' \
    "$work/still.png"
  mv "$work/still.png" "docs/media/$name.png"
done
