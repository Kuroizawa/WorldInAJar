# AGENTS.md

World in a Jar for **Pumpkin MC** — a Rust/WASM port of the Paper plugin at
`~/IdeaProjects/WorldInAJar` (Java, read-only reference; never edit it).

## Read first, every task
1. `.agents/skills/wiaj-port-workflow/SKILL.md` — how to work in this repo (mandatory rules).
2. `.agents/skills/pumpkin-plugin-dev/SKILL.md` — the Pumpkin plugin API. Do not guess API
   names; they are documented there and in `.reference/pumpkin-0.3` (pinned source).
3. `docs/port/PARITY.md` — what is being ported, the architecture decisions (D1–D11) and order.
4. The plan file you were given in `docs/port/plans/` — it is the specification of your task.

## Layout
- `crates/wiaj-core/` — pure logic, **no Pumpkin dependency**, natively unit-tested.
- `src/` — the plugin (cdylib, `wasm32-wasip3`, plugin API v0.2), thin glue over `wiaj-core`.
- `docs/port/java-spec/` — exhaustive behavioral specs of the Java plugin (with `File.java:line`).
- `docs/port/research/` — raw research on Pumpkin internals (long; the skills distill it).
- `.reference/pumpkin-0.3` (tag `0.3.0+26.4-26.70`: the API crate we compile against and the server we
  run and target, Minecraft 26.4), `.reference/gourd-perms` — read-only sources. `.reference/pumpkin`
  (tag `0.2.2+26.3-26.60`) and `.reference/pumpkin-master` (commit `f8a6960`) are the sources of 1.2.0;
  older docs cite them.
- `run/` — local test server (git-ignored). `scripts/dev.sh` — test / build / deploy / smoke.

## Commands
- `scripts/dev.sh test` — native unit tests (`wiaj-core`)
- `scripts/dev.sh build` — release wasm
- `SMOKE_COMMANDS=$'jar selftest' scripts/dev.sh smoke 25` — boot the server headless, run
  console commands, fail on plugin errors
- `scripts/bot-test.sh` — play the in-game scenarios with the headless bot client
  (`tools/wiaj-bot`, `docs/BOT_TESTING.md`)

Do not commit or push; leave finished work in the working tree for review.
