#!/usr/bin/env bash
# Development helper for the World in a Jar Pumpkin plugin.
#   scripts/dev.sh test          - native unit tests of the pure crate (wiaj-core), release profile
#   scripts/dev.sh build         - release build of the wasm plugin
#   scripts/dev.sh deploy        - build + copy the wasm into run/plugins/
#   scripts/dev.sh smoke [secs]  - deploy, boot the server headless, feed console commands
#                                  from $SMOKE_COMMANDS (newline separated), wait, feed
#                                  $SMOKE_LATE_COMMANDS, stop, and fail if the log contains
#                                  plugin errors/panics.
#   scripts/dev.sh run           - deploy + run the server interactively (needs a TTY)
#   scripts/dev.sh release       - unit tests, release build, then release/world_in_a_jar-<version>.wasm
#                                  (and a copy in release/pumpkin/versions/); both are git-ignored
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
# Keep the builder's home directory out of the binary (panic messages embed source paths).
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=~"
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
    # $SMOKE_LATE_COMMANDS run after the wait, just before `stop` (e.g. a second `jar selftest phases`
    # to measure the window in between).
    ( sleep 4; printf '%s\n' "${SMOKE_COMMANDS:-}"; sleep "$secs"; printf '%s\n' "${SMOKE_LATE_COMMANDS:-}"; sleep 1; printf 'stop\n'; sleep 5 ) \
      | timeout -s INT $((secs + 30)) ./pumpkin > "$log" 2>&1 || true
    sed -i 's/\x1b\[[0-9;]*m//g' "$log"
    grep -E 'WorldInAJar|world_in_a_jar|wiaj' "$log" || true
    if ! grep -q 'Loaded WorldInAJar' "$log"; then echo "SMOKE FAIL: plugin did not load"; tail -30 "$log"; exit 1; fi
    if grep -E -i 'panicked|wasm trap|wasm backtrace|unreachable|SELFTEST FAIL| ERROR ' "$log"; then
      echo "SMOKE FAIL: errors in run/smoke.log"; exit 1
    fi
    echo "SMOKE OK (full log: run/smoke.log)"
    ;;
  release)
    cd "$ROOT"
    version="$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)"
    [ -n "$version" ] || { echo "no version in Cargo.toml"; exit 1; }
    "$0" test
    cargo build --release
    [ -f "$WASM" ] || { echo "RELEASE FAILED: no $WASM"; exit 1; }
    mkdir -p release/pumpkin/versions
    cp "$WASM" "release/world_in_a_jar-$version.wasm"
    cp "$WASM" "release/pumpkin/versions/world_in_a_jar-$version.wasm"
    [ -f "release/pumpkin/versions/v$version.txt" ] || echo "warning: release/pumpkin/versions/v$version.txt (the release notes) is missing"
    echo "RELEASE OK: release/world_in_a_jar-$version.wasm ($(stat -c %s "release/world_in_a_jar-$version.wasm") bytes, sha256 $(sha256sum "release/world_in_a_jar-$version.wasm" | cut -d' ' -f1))"
    ;;
  run)
    "$0" deploy
    cd "$RUN" && exec ./pumpkin
    ;;
  *)
    sed -n '2,10p' "$0"; exit 2
    ;;
esac
