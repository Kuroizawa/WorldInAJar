#!/usr/bin/env bash
# Rebuilds the plugin from the committed tip of a branch (default: pumpkin-port) in a separate
# worktree and restarts the local playtest server (playtest/, port 25565) with it.
#   scripts/playtest.sh [branch]   - build + deploy + restart
#   scripts/playtest.sh status     - is it running, which commit is deployed
#   scripts/playtest.sh stop       - stop the server
# Console commands: echo "<command>" > playtest/console     Log: playtest/server.log
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PLAY="$ROOT/playtest"
WT="$ROOT/../WorldInAJar-play"
TARGET="$ROOT/target/play"

server_pid() {
  local p
  for p in $(pgrep -x wiaj-playtest || true); do
    if [ "$(readlink -f "/proc/$p/cwd" 2>/dev/null)" = "$(readlink -f "$PLAY")" ]; then echo "$p"; return; fi
  done
}

stop_server() {
  local pid; pid="$(server_pid)"
  [ -z "$pid" ] && return 0
  ( echo "say Server restarting to update World in a Jar..." > "$PLAY/console" ) 2>/dev/null || true
  sleep 3
  ( echo "stop" > "$PLAY/console" ) 2>/dev/null || true
  for _ in $(seq 1 30); do [ -z "$(server_pid)" ] && return 0; sleep 1; done
  kill -INT "$pid" 2>/dev/null || true
  for _ in $(seq 1 15); do [ -z "$(server_pid)" ] && return 0; sleep 1; done
  echo "server did not stop" >&2; return 1
}

start_server() {
  cd "$PLAY"
  rm -f console && mkfifo console
  # A transient user unit when systemd is there: a process that is only detached with setsid stays
  # in the cgroup of the shell that started it and is terminated with it (seen: exactly 30 minutes
  # after a start from an agent's shell).
  # Plugin debug lines (click decisions, spectator starts, guard verdicts) are kept: a report from
  # a real client can then be traced in server.log.
  local log="${PLAYTEST_RUST_LOG:-info,pumpkin_wasm_host::logging=debug,pumpkin_wasm_host_common=debug}"
  local run="while true; do cat console; done | RUST_LOG='$log' ./wiaj-playtest > server.log 2>&1"
  if command -v systemd-run >/dev/null 2>&1 && systemctl --user show-environment >/dev/null 2>&1; then
    # The console feeder loop outlives a stopped server: end the old unit first.
    systemctl --user stop wiaj-playtest.service >/dev/null 2>&1 || true
    systemctl --user reset-failed wiaj-playtest.service >/dev/null 2>&1 || true
    systemd-run --user --quiet --collect --unit=wiaj-playtest --working-directory="$PLAY" sh -c "$run"
  else
    ( setsid nohup sh -c "$run" >/dev/null 2>&1 & )
  fi
  for _ in $(seq 1 30); do
    if grep -q 'Server is now running' server.log 2>/dev/null; then return 0; fi
    sleep 1
  done
  echo "server did not report startup; see playtest/server.log" >&2; return 1
}

case "${1:-pumpkin-port}" in
  status)
    pid="$(server_pid)"; echo "running: ${pid:-no}"; cat "$PLAY/DEPLOYED" 2>/dev/null || echo "deployed: unknown"
    ;;
  stop)
    stop_server; echo "stopped"
    ;;
  *)
    branch="${1:-pumpkin-port}"
    commit="$(git -C "$ROOT" rev-parse --short "$branch")"
    [ -d "$WT" ] || git -C "$ROOT" worktree add -q --detach "$WT" "$branch"
    git -C "$WT" checkout -q --detach "$commit"
    git -C "$WT" reset -q --hard "$commit"
    ( cd "$WT" && CARGO_TARGET_DIR="$TARGET" cargo build --release 2>&1 | tail -2 )
    # The build target comes from the branch (wasm32-wasip2 up to 1.2.0, wasm32-wasip3 from 1.3.0).
    triple="$(sed -n 's/^target *= *"\(.*\)"/\1/p' "$WT/.cargo/config.toml" | head -1)"
    wasm="$TARGET/${triple:-wasm32-wasip3}/release/world_in_a_jar.wasm"
    [ -f "$wasm" ] || { echo "build produced no wasm" >&2; exit 1; }
    stop_server
    # The server binary runs under its own process name so that a stray `pkill pumpkin` from a
    # test run cannot take the playtest server down.
    cp -u "$PLAY/pumpkin" "$PLAY/wiaj-playtest"
    cp "$wasm" "$PLAY/plugins/world_in_a_jar.wasm"
    echo "deployed: $commit ($(git -C "$ROOT" log -1 --format=%s "$commit")) at $(date '+%F %T')" > "$PLAY/DEPLOYED"
    start_server
    sed 's/\x1b\[[0-9;]*m//g' "$PLAY/server.log" | grep -E 'Starting Pumpkin|WorldInAJar [0-9]| ERROR ' | cut -c1-140
    cat "$PLAY/DEPLOYED"
    ;;
esac
