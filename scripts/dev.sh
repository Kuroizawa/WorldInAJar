#!/usr/bin/env bash
# Development helper for the World in a Jar Pumpkin plugin.
#   scripts/dev.sh test          - native unit tests of the pure crate (wiaj-core), release profile
#   scripts/dev.sh build         - release build of the wasm plugin
#   scripts/dev.sh deploy        - build + copy the wasm into run/plugins/
#   scripts/dev.sh smoke [secs]  - deploy, boot the server headless, feed console commands
#                                  from $SMOKE_COMMANDS (newline separated), stop, and fail
#                                  if the log contains plugin errors/panics.
#   scripts/dev.sh run           - deploy + run the server interactively (needs a TTY)
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
RUN="$ROOT/run"
WASM="$ROOT/target/wasm32-wasip2/release/world_in_a_jar.wasm"
HOST_TARGET="$(rustc -vV | sed -n 's/^host: //p')"

cmd="${1:-}"; shift || true
case "$cmd" in
  test)
    cd "$ROOT" && cargo test --release -p wiaj-core --target "$HOST_TARGET" "$@"
    ;;
  build)
    cd "$ROOT" && cargo build --release
    ;;
  deploy)
    cd "$ROOT" && cargo build --release
    mkdir -p "$RUN/plugins" && cp "$WASM" "$RUN/plugins/world_in_a_jar.wasm"
    echo "deployed $(stat -c %s "$WASM") bytes -> run/plugins/world_in_a_jar.wasm"
    ;;
  smoke)
    secs="${1:-12}"
    "$0" deploy
    cd "$RUN"
    log="$RUN/smoke.log"
    # Console commands are read from stdin; give the server time to boot first.
    ( sleep 4; printf '%s\n' "${SMOKE_COMMANDS:-}"; sleep "$secs"; printf 'stop\n'; sleep 5 ) \
      | timeout -s INT $((secs + 30)) ./pumpkin > "$log" 2>&1 || true
    sed -i 's/\x1b\[[0-9;]*m//g' "$log"
    grep -E 'WorldInAJar|world_in_a_jar|wiaj' "$log" || true
    if ! grep -q 'Loaded WorldInAJar' "$log"; then echo "SMOKE FAIL: plugin did not load"; tail -30 "$log"; exit 1; fi
    if grep -E -i 'panicked|wasm trap|wasm backtrace|unreachable|SELFTEST FAIL| ERROR ' "$log"; then
      echo "SMOKE FAIL: errors in run/smoke.log"; exit 1
    fi
    echo "SMOKE OK (full log: run/smoke.log)"
    ;;
  run)
    "$0" deploy
    cd "$RUN" && exec ./pumpkin
    ;;
  *)
    sed -n '2,10p' "$0"; exit 2
    ;;
esac
