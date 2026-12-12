#!/usr/bin/env bash
# In-game integration tests with a headless bot player (tools/wiaj-bot).
#   scripts/bot-test.sh [options] [scenario...]
#     scenario   name or path of a .scn file (default: every tools/wiaj-bot/scenarios/*.scn)
#     --no-build reuse the last plugin wasm and bot binary
#     -v         echo the bot transcript live to stderr
#     A scenario <name>.scn may have a companion <name>.bot2 (not a .scn, so it is not run on its
#     own): a second bot "<BOT_NAME>2" plays it at the same time on the same server. The two
#     scenarios synchronize through the shared chat (`console tellraw @a "TOKEN"` in one,
#     `expect_chat TOKEN` in the other). The run fails when either bot fails.
#     A scenario can set plugin config keys before its server starts with header lines
#     `# config: jar.last-holder-minutes=0.05` (dotted key = TOML value; strings need their quotes).
#     They are written to the throwaway server's plugins/data/WorldInAJar/config.toml; every other
#     key keeps its default.
#     `# file: <name>=<path>` header lines copy a fixture (path relative to the scenario's
#     directory) to plugins/data/WorldInAJar/<name> before the server starts (e.g. a pre-seeded
#     jars.json; the fixtures of plan 12 name the default bot, BOT_NAME=WiajBot).
#     `# tree: <dest>=<dir>` header lines copy a whole fixture directory (path relative to the
#     scenario's directory) to <dest>, a path relative to the throwaway server directory (e.g.
#     `# tree: plugins/data/WorldInAJar/cells=fixtures/padding-era/cells`, or the region files of the
#     interior world under `world/world_in_a_jar/...`): a server saved by an older version.
#     `# plugins: path/to/extra.wasm` header lines (or $BOT_PLUGINS) copy additional plugins next to
#     ours (`# plugins: gourdperms` builds GourdPerms from .reference/gourd-perms;
#     `# plugins: voiceplugin` builds the PumpkinVoice fork ($PV_FORK, branch feat/addon-api) into
#     target/voice-plugin/; `# plugins: dhplugin` builds the Distant Horizons support fork
#     ($DH_FORK, branch feat/dh-world-policy-api) with its own toolchain (pnpm) and keeps the wasm in
#     target/dh-plugin/; when that toolchain is missing, or the server refuses any of these plugins
#     because it was built for another plugin API, the scenario is SKIPPED, loudly;
#     `# plugins: dhfixture` builds tools/wiaj-bot/fixtures/dh-fixture into target/dh-fixture/: a
#     tiny plugin named DistantHorizonsSupportPumpkin that answers the documented messages).
#     Before the bot joins, mob spawning is turned off and every non-player entity is removed
#     (Pumpkin 0.3.0 spawns animals with new chunks); `# wild-mobs: on` keeps them.
#   env: BOT_PORT (default 25600), BOT_NAME (default WiajBot), BOT_RUST_LOG (server log filter,
#        default "info,pumpkin_wasm_host::logging=debug,pumpkin_wasm_host_common=debug" so the plugin's debug lines are visible)
#
# For every scenario: copies the working tree to target/bot-src, builds the plugin there with a
# private target dir (target/bot-plugin), builds the bot (target/bot-build), creates a fresh
# throwaway server in target/bot-server/ (from run/: binary + pumpkin.toml, port BOT_PORT,
# offline mode, fresh world, empty plugin data), starts it, runs the scenario, stops it.
# Results: target/bot-server/results/<scenario>.{report,transcript,server.log}; the last server
# log also stays at target/bot-server/server.log. Exit code non-zero if any assertion failed.
# Never touches run/ (except reading the binary and pumpkin.toml) or playtest/.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="$ROOT/target/bot-server"
RESULTS="$OUT/results"
SRC_COPY="$ROOT/target/bot-src"
PLUGIN_TARGET="$ROOT/target/bot-plugin"
BOT_TARGET="$ROOT/target/bot-build"
SCN_DIR="$ROOT/tools/wiaj-bot/scenarios"
PORT="${BOT_PORT:-25600}"
NAME="${BOT_NAME:-WiajBot}"
# Plugin log lines are re-emitted by the host under its own module: `pumpkin_wasm_host` from
# Pumpkin 0.3.0 (`pumpkin-wasm-host/src/logging.rs`), `pumpkin_wasm_host_common` before.
SERVER_RUST_LOG="${BOT_RUST_LOG:-info,pumpkin_wasm_host::logging=debug,pumpkin_wasm_host_common=debug}"
HOST_TRIPLE="$(rustc -vV | sed -n 's/^host: //p')"
BOT_BIN="$BOT_TARGET/$HOST_TRIPLE/release/wiaj-bot"
WASM="$PLUGIN_TARGET/wasm32-wasip3/release/world_in_a_jar.wasm"

build=1; verbose=(); scenarios=()
for a in "$@"; do
  case "$a" in
    --no-build) build=0 ;;
    -v) verbose=(-v) ;;
    -h|--help) sed -n '2,36p' "$0"; exit 0 ;;
    *) scenarios+=("$a") ;;
  esac
done
if [ ${#scenarios[@]} -eq 0 ]; then
  for f in "$SCN_DIR"/*.scn; do scenarios+=("$f"); done
fi

SERVER_PID=""; BOT_PID=""; BOT2_PID=""
cleanup() {
  local rc=$?
  if [ -n "$BOT_PID" ] && kill -0 "$BOT_PID" 2>/dev/null; then kill "$BOT_PID" 2>/dev/null || true; fi
  if [ -n "$BOT2_PID" ] && kill -0 "$BOT2_PID" 2>/dev/null; then kill "$BOT2_PID" 2>/dev/null || true; fi
  stop_server
  exec 3>&- 2>/dev/null || true
  exit $rc
}
trap cleanup EXIT
trap 'exit 130' INT TERM

stop_server() {
  [ -z "$SERVER_PID" ] && return 0
  if kill -0 "$SERVER_PID" 2>/dev/null; then
    { echo "stop" >&3; } 2>/dev/null || true
    for _ in $(seq 1 40); do kill -0 "$SERVER_PID" 2>/dev/null || break; sleep 0.25; done
    kill -INT "$SERVER_PID" 2>/dev/null || true
    for _ in $(seq 1 20); do kill -0 "$SERVER_PID" 2>/dev/null || break; sleep 0.25; done
    kill -9 "$SERVER_PID" 2>/dev/null || true
  fi
  wait "$SERVER_PID" 2>/dev/null || true
  SERVER_PID=""
}

port_busy() { ss -Hltn "sport = :$1" 2>/dev/null | grep -q .; }

# ---------------------------------------------------------------- build
# A failing build is fatal and loud: the whole cargo output goes to target/bot-*-build.log, its
# tail is printed and the script exits with status 2 (nothing is run against a stale binary).
build_or_die() {  # build_or_die <label> <log> <command...>
  local label="$1" log="$2"; shift 2
  if ! "$@" > "$log" 2>&1; then
    echo "BUILD FAILED: $label (full log: ${log#"$ROOT"/})"
    grep -v -e 'future version of Rust' -e 'future-incompat' "$log" | tail -40
    exit 2
  fi
  echo "   $label: ok ($(grep -E '^warning: `' "$log" | tail -1 | sed 's/^warning: //' || true))"
}
if [ "$build" = 1 ]; then
  echo "== building plugin from the working tree (private copy: target/bot-src)"
  mkdir -p "$SRC_COPY" "$PLUGIN_TARGET" "$BOT_TARGET"
  # Sync by content, without preserving modification times: a changed file gets a fresh mtime
  # (cargo's fingerprint sees it as newer than the last build, also after a revert to an older
  # file), an unchanged file keeps its old one (no needless rebuild).
  # (files deleted in the working tree but still tracked are skipped: rsync would fail on them)
  ( cd "$ROOT" && git ls-files -co --exclude-standard -z \
      | grep -zv -e '^playtest/' -e '^run/' -e '^tools/' -e '^target/' -e '^release/' \
      | while IFS= read -r -d '' f; do [ -e "$f" ] && printf '%s\0' "$f"; done \
      | rsync -rlc --delete --from0 --files-from=- ./ "$SRC_COPY/" ) \
    || { echo "BUILD FAILED: could not copy the working tree to target/bot-src"; exit 2; }
  rm -f "$WASM"
  build_or_die "plugin" "$ROOT/target/bot-plugin-build.log" \
    bash -c "cd '$SRC_COPY' && CARGO_TARGET_DIR='$PLUGIN_TARGET' cargo build --release"
  [ -f "$WASM" ] || { echo "BUILD FAILED: cargo succeeded but produced no $WASM"; exit 2; }
  echo "== building wiaj-bot"
  rm -f "$BOT_BIN"
  build_or_die "wiaj-bot" "$ROOT/target/bot-bot-build.log" \
    bash -c "cd '$ROOT/tools/wiaj-bot' && CARGO_TARGET_DIR='$BOT_TARGET' cargo build --release --target '$HOST_TRIPLE'"
  [ -x "$BOT_BIN" ] || { echo "BUILD FAILED: cargo succeeded but produced no $BOT_BIN"; exit 2; }
fi
[ -f "$WASM" ] || { echo "no plugin wasm at $WASM (run without --no-build)"; exit 2; }
[ -x "$BOT_BIN" ] || { echo "no bot binary at $BOT_BIN (run without --no-build)"; exit 2; }
[ -x "$ROOT/run/pumpkin" ] || { echo "run/pumpkin missing (the nightly server binary)"; exit 2; }

# ---------------------------------------------------------------- server dir
# `# config: dotted.key=value` header lines of a scenario -> the plugin's config.toml (written
# before the server starts, so the plugin loads it; keys not named keep their defaults).
write_scenario_config() {
  local scn="$1" dir="$OUT/plugins/data/WorldInAJar" lines
  lines="$(grep -E '^#[[:space:]]*config:' "$scn" | sed -E 's/^#[[:space:]]*config:[[:space:]]*//' || true)"
  # The scenarios' coordinates were written for jars of scale 32 (the default until 1.1.1): that
  # stays the base of every run unless a scenario names its own jar.scale.
  if ! printf '%s\n' "$lines" | grep -q '^jar\.scale='; then
    lines="$(printf 'jar.scale=32\n%s' "$lines")"
  fi
  mkdir -p "$dir"
  printf '%s\n' "$lines" | awk -F= '{
      key=$1; val=substr($0, length($1)+2); n=split(key, parts, ".");
      sec=""; for (i=1; i<n; i++) { sec = sec (i>1 ? "." : "") parts[i] }
      print sec "\t" parts[n] "\t" val }' \
    | sort -s -t "$(printf '\t')" -k1,1 \
    | awk -F'\t' '$1!=cur { cur=$1; if (cur != "") print "[" cur "]" } { print $2 " = " $3 }' > "$dir/config.toml"
  echo "   scenario config -> plugins/data/WorldInAJar/config.toml: $(tr '\n' ' ' < "$dir/config.toml")"
}

# `# file: name=path` header lines: fixture files copied into the plugin's data folder.
write_scenario_files() {
  local scn="$1" dir="$OUT/plugins/data/WorldInAJar" line name src
  { grep -E '^#[[:space:]]*file:' "$scn" || true; } | sed -E 's/^#[[:space:]]*file:[[:space:]]*//' | while IFS= read -r line; do
    name="${line%%=*}"; src="$(dirname "$scn")/${line#*=}"
    [ -f "$src" ] || { echo "scenario fixture not found: $src"; exit 2; }
    mkdir -p "$dir/$(dirname "$name")"
    cp "$src" "$dir/$name"
    echo "   scenario file -> plugins/data/WorldInAJar/$name (from ${line#*=})"
  done
}

# `# tree: dest=dir` header lines: whole fixture directories copied into the server directory.
write_scenario_trees() {
  local scn="$1" line dest src
  { grep -E '^#[[:space:]]*tree:' "$scn" || true; } | sed -E 's/^#[[:space:]]*tree:[[:space:]]*//' | while IFS= read -r line; do
    dest="$OUT/${line%%=*}"; src="$(dirname "$scn")/${line#*=}"
    [ -d "$src" ] || { echo "scenario fixture directory not found: $src"; exit 2; }
    mkdir -p "$dest"
    cp -r "$src/." "$dest/"
    echo "   scenario tree -> ${line%%=*} (from ${line#*=})"
  done
}

# `# plugins: <path.wasm>[ <path.wasm>...]` header (or $BOT_PLUGINS, space separated): extra plugin
# files copied next to ours before the server starts. A relative path is relative to the
# repository root; a missing file is a loud failure. The word `gourdperms` stands for the
# GourdPerms plugin built from .reference/gourd-perms (see build_gourdperms).
GOURD_TARGET="$ROOT/target/gourd-perms"
GOURD_WASM="$GOURD_TARGET/build/wasm32-wasip2/release/GourdPerms.wasm"

# Builds GourdPerms from a copy of .reference/gourd-perms (that directory is never written to)
# into target/gourd-perms/ (own Cargo project, own target dir) unless the wasm is up to date.
build_gourdperms() {
  local src="$ROOT/.reference/gourd-perms"
  [ -f "$src/Cargo.toml" ] || { echo "GourdPerms sources missing: $src"; exit 2; }
  if [ -f "$GOURD_WASM" ] && [ -z "$(find "$src/src" "$src/Cargo.toml" "$src/Cargo.lock" -newer "$GOURD_WASM" -print -quit)" ]; then
    return 0
  fi
  echo "== building GourdPerms (target/gourd-perms)"
  rm -rf "$GOURD_TARGET/src-copy"; mkdir -p "$GOURD_TARGET/src-copy"
  cp -r "$src/Cargo.toml" "$src/Cargo.lock" "$src/src" "$GOURD_TARGET/src-copy/"
  # (the copy lives below this repository: an empty [workspace] keeps cargo from adopting it)
  printf '\n[workspace]\n' >> "$GOURD_TARGET/src-copy/Cargo.toml"
  build_or_die "GourdPerms" "$GOURD_TARGET/build.log" \
    bash -c "cd '$GOURD_TARGET/src-copy' && CARGO_TARGET_DIR='$GOURD_TARGET/build' cargo build --release --target wasm32-wasip2"
  [ -f "$GOURD_WASM" ] || { echo "BUILD FAILED: no $GOURD_WASM"; exit 2; }
}

# The forks of the soft integrations (plan 14). Read-only sources: only ignored build output is
# written, into this repository's target/ (never /tmp).
PV_FORK="${PV_FORK:-$HOME/Documents/Github/PumpkinVoice}"
DH_FORK="${DH_FORK:-$HOME/Documents/Github/pumpkin-plugins}"
VOICE_TARGET="$ROOT/target/voice-plugin"
VOICE_WASM="$VOICE_TARGET/wasm32-wasip2/release/pumpkin_voice.wasm"
FIXTURE_SRC="$ROOT/tools/wiaj-bot/fixtures/dh-fixture"
FIXTURE_TARGET="$ROOT/target/dh-fixture"
FIXTURE_WASM="$FIXTURE_TARGET/wasm32-wasip2/release/dh_fixture.wasm"
DH_DIR="$ROOT/target/dh-plugin"
DH_WASM="$DH_DIR/distant-horizons-support-pumpkin.wasm"

# Builds the PumpkinVoice fork into target/voice-plugin/ unless the wasm is up to date.
build_voiceplugin() {
  [ -f "$PV_FORK/Cargo.toml" ] || { echo "PumpkinVoice fork missing: $PV_FORK (set PV_FORK)"; exit 2; }
  if [ -f "$VOICE_WASM" ] && [ -z "$(find "$PV_FORK/src" "$PV_FORK/pumpkin-voice-api/src" "$PV_FORK/Cargo.toml" "$PV_FORK/Cargo.lock" "$PV_FORK/build.rs" -newer "$VOICE_WASM" -print -quit)" ]; then
    return 0
  fi
  echo "== building PumpkinVoice (target/voice-plugin)"
  mkdir -p "$VOICE_TARGET"
  build_or_die "PumpkinVoice" "$ROOT/target/voice-plugin-build.log" \
    bash -c "cd '$PV_FORK' && CARGO_TARGET_DIR='$VOICE_TARGET' cargo build --release --target wasm32-wasip2 --locked"
  [ -f "$VOICE_WASM" ] || { echo "BUILD FAILED: no $VOICE_WASM"; exit 2; }
}

# Builds the fixture that stands in for DistantHorizonsSupportPumpkin.
build_dhfixture() {
  if [ -f "$FIXTURE_WASM" ] && [ -z "$(find "$FIXTURE_SRC/src" "$FIXTURE_SRC/Cargo.toml" -newer "$FIXTURE_WASM" -print -quit)" ]; then
    return 0
  fi
  echo "== building the Distant Horizons fixture (target/dh-fixture)"
  mkdir -p "$FIXTURE_TARGET"
  build_or_die "dh-fixture" "$ROOT/target/dh-fixture-build.log" \
    bash -c "cd '$FIXTURE_SRC' && CARGO_TARGET_DIR='$FIXTURE_TARGET' cargo build --release --target wasm32-wasip2"
  [ -f "$FIXTURE_WASM" ] || { echo "BUILD FAILED: no $FIXTURE_WASM"; exit 2; }
}

# Builds the Distant Horizons support plugin (TypeScript, built with pnpm in the fork's package
# directory: its ignored build/ folder is the only thing written there). Returns 1 when the
# toolchain is not available: the caller skips the scenario, loudly.
build_dhplugin() {
  local pkg="$DH_FORK/packages/distant-horizons-support-pumpkin"
  [ -d "$pkg" ] || { echo "SKIP: Distant Horizons fork missing: $DH_FORK (set DH_FORK)"; return 1; }
  if [ -f "$DH_WASM" ] && [ -z "$(find "$pkg/src" "$DH_FORK/tools/apis/distant-horizons-support-api/src" "$pkg/package.json" -newer "$DH_WASM" -print -quit)" ]; then
    return 0
  fi
  command -v pnpm >/dev/null 2>&1 || { echo "SKIP: pnpm is not installed: the Distant Horizons plugin cannot be built"; return 1; }
  echo "== building DistantHorizonsSupportPumpkin (target/dh-plugin)"
  mkdir -p "$DH_DIR"
  if ! ( cd "$pkg" && timeout 900 pnpm build ) > "$ROOT/target/dh-plugin-build.log" 2>&1; then
    echo "SKIP: the Distant Horizons plugin build failed (target/dh-plugin-build.log):"; tail -8 "$ROOT/target/dh-plugin-build.log"
    return 1
  fi
  cp "$pkg/build/distant-horizons-support-pumpkin.wasm" "$DH_WASM" || return 1
}

# Builds what the scenario's `# plugins:` line names that needs building; returns 1 (scenario
# skipped) only when the Distant Horizons plugin cannot be built.
prepare_scenario_plugins() {
  local scn="$1" list p
  list="$({ grep -E '^#[[:space:]]*plugins:' "$scn" || true; } | sed -E 's/^#[[:space:]]*plugins:[[:space:]]*//') ${BOT_PLUGINS:-}"
  for p in $list; do
    case "$p" in
      voiceplugin) build_voiceplugin ;;
      dhplugin) build_dhplugin || return 1 ;;
      dhfixture) build_dhfixture ;;
      */*) [ -f "$p" ] || [ -f "$ROOT/$p" ] || { echo "SKIP: scenario plugin file missing: $p (see the scenario's header)"; return 1; } ;;
    esac
  done
}

copy_scenario_plugins() {
  local scn="$1" list p
  list="$({ grep -E '^#[[:space:]]*plugins:' "$scn" || true; } | sed -E 's/^#[[:space:]]*plugins:[[:space:]]*//') ${BOT_PLUGINS:-}"
  for p in $list; do
    if [ "$p" = gourdperms ]; then build_gourdperms; p="$GOURD_WASM"; fi
    if [ "$p" = voiceplugin ]; then p="$VOICE_WASM"; fi
    if [ "$p" = dhplugin ]; then p="$DH_WASM"; fi
    if [ "$p" = dhfixture ]; then p="$FIXTURE_WASM"; fi
    case "$p" in /*) ;; *) p="$ROOT/$p" ;; esac
    [ -f "$p" ] || { echo "scenario plugin not found: $p"; exit 2; }
    cp "$p" "$OUT/plugins/$(basename "$p")"
    echo "   scenario plugin -> plugins/$(basename "$p")"
  done
}

prepare_server() {
  rm -rf "$OUT/world" "$OUT/plugins" "$OUT/data" "$OUT/logs" "$OUT/server.log" "$OUT/console"
  mkdir -p "$OUT/plugins" "$RESULTS"
  if ! cmp -s "$ROOT/run/pumpkin" "$OUT/pumpkin" 2>/dev/null; then cp "$ROOT/run/pumpkin" "$OUT/pumpkin"; fi
  cp "$WASM" "$OUT/plugins/world_in_a_jar.wasm"
  copy_scenario_plugins "$1"
  write_scenario_config "$1"
  write_scenario_files "$1"
  write_scenario_trees "$1"
  # Section-aware rewrite of run/pumpkin.toml.
  awk -v port="$PORT" '
    /^\[/ { sec=$0 }
    sec=="" && /^allow_flight *=/      { print "allow_flight = true"; next }
    sec=="" && /^spawn_protection *=/  { print "spawn_protection = 0"; next }
    sec=="[networking.java]" && /^address *=/     { print "address = \"127.0.0.1:" port "\""; next }
    sec=="[networking.java]" && /^online_mode *=/ { print "online_mode = false"; next }
    sec=="[networking.java]" && /^encryption *=/  { print "encryption = false"; next }
    sec=="[networking.java]" && /^view_distance *=/ { print "view_distance = 6"; next }
    sec=="[networking.java.authentication]" && /^enabled *=/ { print "enabled = false"; next }
    sec=="[networking.bedrock]" && /^enabled *=/  { print "enabled = false"; next }
    sec=="[networking.query]" && /^enabled *=/    { print "enabled = false"; next }
    sec=="[networking.management]" && /^enabled *=/ { print "enabled = false"; next }
    sec=="[networking.lan_broadcast]" && /^enabled *=/ { print "enabled = false"; next }
    sec=="[logging]" && /^color *=/ { print "color = false"; next }
    sec=="[logging]" && /^file *=/  { print "file = \"\""; next }
    sec=="[commands]" && /^use_tty *=/ { print "use_tty = false"; next }
    sec=="[update_checker]" && /^enabled *=/ { print "enabled = false"; next }
    sec=="[telemetry]" && /^enabled *=/ { print "enabled = false"; next }
    { print }
  ' "$ROOT/run/pumpkin.toml" > "$OUT/pumpkin.toml"
  grep -q '^address = "127.0.0.1:'"$PORT"'"' "$OUT/pumpkin.toml" || { echo "could not set the port in pumpkin.toml"; exit 2; }
  grep -q '^online_mode = false' "$OUT/pumpkin.toml" || { echo "could not set offline mode"; exit 2; }
}

start_server() {
  mkfifo "$OUT/console"
  # fd 3 keeps a writer open on the fifo so the server never reads EOF from stdin.
  exec 3<>"$OUT/console"
  ( cd "$OUT" && RUST_LOG="$SERVER_RUST_LOG" exec ./pumpkin < "$OUT/console" > "$OUT/server.log" 2>&1 ) &
  SERVER_PID=$!
  for _ in $(seq 1 240); do
    if grep -q 'Server is now running' "$OUT/server.log" 2>/dev/null; then return 0; fi
    kill -0 "$SERVER_PID" 2>/dev/null || break
    sleep 0.25
  done
  echo "server did not start; tail of server.log:"; tail -20 "$OUT/server.log"; return 1
}

# ---------------------------------------------------------------- run
total_fail=0; skipped=0
for scn in "${scenarios[@]}"; do
  [ -f "$scn" ] || scn="$SCN_DIR/${scn%.scn}.scn"
  [ -f "$scn" ] || { echo "no such scenario: $scn"; total_fail=1; continue; }
  base="$(basename "$scn" .scn)"
  echo "== scenario $base"
  if ! prepare_scenario_plugins "$scn"; then
    echo "== $base: SKIPPED (a plugin this scenario needs could not be built; see above)"
    skipped=$((skipped + 1))
    continue
  fi
  if port_busy "$PORT"; then echo "FAIL port $PORT is already in use (another bot-test run?)"; total_fail=1; break; fi
  prepare_server "$scn"
  if ! start_server; then total_fail=1; stop_server; continue; fi
  # A third-party plugin of the scenario built for another plugin API (Pumpkin 0.3.0: "unsupported
  # version of the API: 0.1.0"; earlier nightlies: "different iteration of the API"). Our own plugin
  # is never skipped this way.
  refused="$({ grep -E 'Failed to load plugin from .*(different iteration of the API|unsupported version of the API)' "$OUT/server.log" || true; } | { grep -v 'world_in_a_jar' || true; } | head -1)"
  if [ -n "$refused" ]; then
    echo "SKIP: the server refuses a plugin this scenario needs (built for another plugin API: $(printf '%s' "$refused" | cut -c1-200))"
    echo "== $base: SKIPPED"
    skipped=$((skipped + 1))
    stop_server
    exec 3>&- 2>/dev/null || true
    continue
  fi
  # Pumpkin 0.3.0 spawns animals with new chunks and over time (natural_spawner.rs:630). A wild
  # animal standing on a block a scenario uses blocks the placement, and an `@e[type=...]` selector
  # can pick it, so mob spawning is turned off and the spawn area is emptied before the bot joins.
  # A scenario with the header `# wild-mobs: on` keeps them.
  if ! grep -qE '^#[[:space:]]*wild-mobs:[[:space:]]*on' "$scn"; then
    printf 'gamerule spawn_mobs false\nkill @e[type=!player]\n' >&3
    for _ in $(seq 1 40); do
      if sed 's/\x1b\[[0-9;]*m//g' "$OUT/server.log" | grep -qE '^(Killed [0-9]+ entit|No entity was found)'; then break; fi
      sleep 0.25
    done
  fi
  set +e
  "$BOT_BIN" --scenario "$scn" --port "$PORT" --name "$NAME" \
    --console "$OUT/console" --server-log "$OUT/server.log" \
    --transcript "$RESULTS/$base.transcript" --report "$RESULTS/$base.report" "${verbose[@]}" &
  BOT_PID=$!
  second="${scn%.scn}.bot2"
  if [ -f "$second" ]; then
    sleep 1   # the first bot is in the world before the second one joins
    "$BOT_BIN" --scenario "$second" --port "$PORT" --name "${NAME}2" \
      --console "$OUT/console" --server-log "$OUT/server.log" \
      --transcript "$RESULTS/$base.bot2.transcript" --report "$RESULTS/$base.bot2.report" \
      > "$RESULTS/$base.bot2.out" 2>&1 &
    BOT2_PID=$!
  fi
  wait "$BOT_PID"; rc=$?
  BOT_PID=""
  if [ -n "$BOT2_PID" ]; then
    wait "$BOT2_PID"; rc2=$?
    BOT2_PID=""
    echo "-- second bot (${NAME}2), companion scenario $(basename "$second")"
    sed 's/^/[bot2] /' "$RESULTS/$base.bot2.out"
    if [ "$rc2" -ne 0 ]; then rc=1; fi
  fi
  set -e
  stop_server
  exec 3>&- 2>/dev/null || true
  sed -i 's/\x1b\[[0-9;]*m//g' "$OUT/server.log"
  # Plugin errors are failures even when every assertion passed.
  # (The host warnings "Failed to send packet batch / flush packets ... Writing packet failed:
  # Broken pipe (os error 32)" are expected when a scenario quits right after a join; they are
  # not a plugin problem. GourdPerms logs "No such file or directory" once on its very first
  # start, when it reads a config.toml it has not written yet: its own message, filtered too.)
  if grep -E -i 'panicked|wasm trap|wasm backtrace|store failed| ERROR ' "$OUT/server.log" \
      | grep -v 'Writing packet failed: Broken pipe' \
      | grep -v 'No such file or directory.*plugin.target=GourdPerms::config' > "$RESULTS/$base.errors" \
      && [ -s "$RESULTS/$base.errors" ]; then
    echo "FAIL server log has errors (target/bot-server/results/$base.errors):"
    cut -c1-240 "$RESULTS/$base.errors" | head -10
    rc=1
  else
    echo "PASS server log has no ERROR/panic/trap lines"
    rm -f "$RESULTS/$base.errors"
  fi
  cp "$OUT/server.log" "$RESULTS/$base.server.log"
  if [ "$rc" -ne 0 ]; then total_fail=1; echo "== $base: FAILED (exit $rc)"; else echo "== $base: OK"; fi
  echo "   transcript: target/bot-server/results/$base.transcript  server log: target/bot-server/results/$base.server.log"
done
[ "$skipped" -eq 0 ] || echo "== SKIPPED scenarios: $skipped (not counted as failures; see the SKIP lines above)"
exit $total_fail
