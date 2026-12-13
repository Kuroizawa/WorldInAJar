# Plan 18: block states in the previews (double chests, joined blocks, fluids, pairs at the caps)

Owner request (real 26.4 client): "The states of blocks that can join, like chests, must also be
computed correctly in the preview. Have that kind of edge case planned too." Ships in 1.4.0 with
plan 17.

**Revision 2** (after the owner's answers). Changed against revision 1, each marked `[R2]` where
it stands:

- Contents of block entities are **in** for 1.4.0: sign and hanging-sign text, banner patterns,
  head skins, pot sherds, campfire items, a lectern book (3.6, 3.7, G9, phases 6-9).
- Fluids are drawn as **coloured quads** by default (text displays with a translucent background),
  the stand-in blocks of revision 1 stay as a fallback mode (3.3, G3).
- Waterlogged blocks get their water in quad mode (G8).
- Item frames and paintings are **out of reach on this API** (G12, with the missing calls).
- Phases renumbered 1-10; edge cases, checklist and open questions extended.

Unchanged: sections 1.1-1.3, 3.1, 3.2, 3.4, 4 and the appendix.

Line numbers below are those of the working tree on the day this plan was written, while plan 17
was being implemented in the same files. They can be off by a few lines; the function names are
stable. `PW` = `.reference/pumpkin-0.3/crates/pumpkin-plugin-wit/v0.2`, `PC` =
`.reference/pumpkin-0.3/crates/pumpkin-core/src`.

## 1. Facts

### 1.1 How a block state reaches a display today

The preview never computes a block state. It copies the state id the server stores.

| Step | Miniature (interior shown in the jar) | Interior preview (outside world shown inside) |
|---|---|---|
| Read | `world.get_block_state_id` per block (`src/interior/scanner.rs:702`, WIT `PW/world.wit:750`) into the snapshot section (`finish_section`, `scanner.rs:802-816`) | `InteriorJob::read` with a host read closure (`crates/wiaj-core/src/preview/interior.rs:730`), or the outside cache |
| Store | `u16` per block (`crates/wiaj-core/src/snapshot.rs`, `Section`); on disk as full state **strings** with every property | `Arc<Vec<u16>>` per scene; on disk `WJO1`, full state strings (`preview/outside_cache.rs:10-12`) |
| Select | `SampleJob::visit_block` pushes `Sample::new([x,y,z], state)` (`preview/sample.rs:393`) | `InteriorJob::select` pushes `OutsideSample { d, state }` (`preview/interior.rs:971`) |
| Display | `EntityData.state` (`src/preview/exterior.rs:253-261`) | `entity_of` (`src/preview/interior.rs:212-222`) |
| Wire | `block_display_metadata`: index 23, serializer 14, the state id as a VarInt (`preview/wire.rs:432-446`); changes with `block_change_metadata` (`wire.rs:458-464`) | same |

The largest state id of the 26.4 registry is 37 839 (`.reference/pumpkin-0.3/assets/blocks.json`),
so `u16` loses nothing. No display is rotated or mirrored: every transform is translation times an
axis-aligned scale (`preview/transform.rs:3-5` and `:44-55`, `preview/interior.rs:151-160`), and
combined jars are composed by translation only (no rotation code in `snapshot.rs`). `facing`,
`axis`, `rotation`, `type`, `half`, `part` and `shape` therefore stay valid in both previews.
(`preview/mirror.rs` copies entities, it does not mirror geometry.)

### 1.2 What a 26.4 client draws for a block display (proven from the client)

Source: the vanilla 26.4 client jar (`minecraft-26.4-client.jar` in a launcher's library folder;
26.x jars are not obfuscated), decompiled with a Java decompiler, plus its
`assets/minecraft/blockstates` and `models/block`.

- `DisplayRenderer.BlockDisplayRenderer.extractRenderState` calls
  `blockModelResolver.update(state.blockModel, blockState, BLOCK_DISPLAY_CONTEXT)`;
  `BlockModelResolver.update` takes `modelManager.getBlockModelSet().get(blockState)`. The model
  is chosen **per block state**, not per block.
- Ordinary blocks: `BlockStateModelWrapper` over the blockstate JSON variant of exactly that
  state. Fences, walls, panes, bars, stairs, redstone wire, doors, tall plants, pistons, vines,
  glow lichen, sculk vein, fire, tripwire, chorus plant, mushroom blocks, dripleaf, dripstone,
  bamboo, scaffolding, snowy grass, **beds and signs** (plain JSON models in 26.4: `red_bed.json`
  has `facing` x `part` variants, `oak_sign.json` has the 16 rotations) draw exactly like the real
  block of that state.
- Blocks with a special renderer: `BuiltInBlockModels.addDefaults` registers, for **every state**
  of the block, the JSON model plus a special model built from the state's properties:
  chests, trapped chests and copper chests from `FACING` and `TYPE`
  (`createChest(texture, chestType, facing)` with `ChestRenderer.modelTransformation(facing)`,
  closed lid: `openness` 0), ender chest from `FACING`, heads from `ROTATION` / wall `FACING`,
  banners from `ROTATION` / wall `FACING` and the base colour, shulker boxes from `FACING`,
  decorated pot from `HORIZONTAL_FACING`, copper golem statue from `FACING` and `POSE`, bell,
  conduit, enchanting table (closed book), end portal and end gateway cubes.
- **So a block display of `chest[type=left,facing=east]` is the left half of an east-facing double
  chest. Two displays with the two states of a pair look like one double chest.** Nothing has to
  be added for that; the state only has to be the right one, and both halves have to be drawn.
- Tints: `BlockStateModelWrapper.updateTints` calls `BlockTintSource.color(state)`, the colour
  without a world: grass and ferns `GrassColor.getDefaultColor()`, oak-type leaves and vines
  `-12012264` (`0x48B518`), spruce and birch fixed, redstone wire by its `power`, stems by `age`,
  water cauldron and sugar cane untinted. No biome colour can reach a display.
- Light: `BlockModelRenderState.submit` uses `max(display light, the state's own emission)`, so a
  glowing block is bright whatever plan 17 sends.
- A block display draws **nothing** when the state's JSON model has no elements and it has no
  special model. Computed over all 1313 blockstate files of the jar: `air`, `cave_air`,
  `void_air`, `barrier`, `light`, `structure_void`, `moving_piston`, `water`, `lava`,
  `bubble_column` (and the top half of `pitcher_crop` at stages 0-2). Fluids are drawn by
  `FluidRenderer`, which the display path never calls.
- Never drawn by a block display, because only a block entity renderer draws it
  (`BlockEntityRenderers`, compared with `BuiltInBlockModels`): sign and hanging sign **text**,
  banner **patterns**, the **skin** of a player head, decorated pot **sherds**, the lectern
  **book**, campfire and shelf **items**, brushable block item, spawner / trial spawner / vault
  contents, beacon and gateway beams, an open chest lid, an open shulker box, a swinging bell, the
  moving block of a piston. Item frames, paintings and armour stands are entities, not blocks.
- The same per-state models exist in the 26.1.2, 26.2 and 26.3 client jars
  (`BuiltInBlockModels.class` is present). 1.21.11 and older draw special blocks per block
  (a single chest in the default facing). Pumpkin 0.3.0 speaks protocol 778 only.

Not provable here: what the owner's client draws with its mods (Sodium, Iris, entity and block
culling mods are installed). That is on the real-client checklist (section 7).

### 1.3 Where the state is right, and where something is lost (the defects this plan fixes)

Right today, proven by 1.1 and 1.2: every kind in the first bullet group of 1.2, and the static
look of every special block, **when both blocks of a pair are drawn and the world's state is
current**. The server computes those states itself: chest type on placement and the neighbour's
type on place and break (`PC/block/blocks/chests.rs:105-150`, `:423-445`, `:822-880`), and
`get_state_for_neighbor_update` exists for fences, walls, panes, bars, stairs, redstone wire,
doors, beds, tall plants, piston heads, vines, sculk vein / glow lichen, fire, tripwire, chorus
plant, mushroom blocks, dripleaf, dripstone (`speleothem.rs`), bamboo, scaffolding and snowy
blocks (the files of `PC/block/blocks/`). Whether each of them matches vanilla in every case was
not audited: the preview shows the same state id the client gets for the real block, so a server
error shows equally in both.

| # | Loss | Where | Effect |
|---|---|---|---|
| L1 | A pair is cut by the block cap | `sample.rs:394-396` (first `max-blocks` in order), `interior.rs:972-976` (nearest first) | one half of a double chest, door, bed, tall plant or piston is drawn alone: an open-sided half chest |
| L2 | A pair is cut by occlusion culling | `interior.rs:967-970`: each block is shown by its own visibility bit | same, in the interior preview |
| L3 | A pair is cut by the edge of the sampled volume | `outside_offsets` (rounded radius), world height (`interior.rs:962-965`), `is_skipped_offset` (`interior.rs:419-421`: the block under the jar is the floor sample) | same |
| L4 | The neighbour's new state arrives late | `mark_block_hot` marks only the section of the clicked block (`scanner.rs:204-222`); the place event fires before the block is written (skill, "Events fire BEFORE"), so the hot scan can read the old state. The partner in another section, or a scan in that gap, waits for the round robin (`scanner.rs:403-420`, up to a pass plus 10-40 ticks) | after placing the second chest the miniature shows a single chest next to half a double chest for up to a few seconds |
| L5 | State changes without a place or break | no event marks them: door, trapdoor, gate, lever, button, repeater, lamp, crop, fluid flow. Miniature: round robin only. Interior preview: periodic re-read every `preview.block-refresh-ticks` (100) (`src/preview/interior.rs:844-852`, `needs_work` `:116-122`) | a door opened inside shows in the miniature after up to about 2 s plus a pass; outside, after up to 5 s; a pressed button can be missed |
| L6 | Fluids and empty-model blocks are drawn as displays that show nothing | `UNDRAWN_BLOCKS` / `UNDRAWN_INTERIOR_BLOCKS` list only glass, barrier, structure void (`src/interior/palette.rs:190-193`) | a pond or an aquarium is invisible; every water block still costs one entity and counts against `max-blocks` (a jar beside the sea sends thousands of invisible displays and loses real blocks to the cap) |
| L7 | Hairline between the two halves | `EXTERIOR_EPSILON` shrinks every miniature cube (`transform.rs:13`, `:44-55`) | a visible seam through a double chest. **Plan 17 ("no gaps between miniature cubes") owns this**; this plan only checks it |
| L8 | Contents of block entities | not in the state (1.2) | no sign text, banner pattern, head skin, pot sherds, book, items; lids closed |
| L9 | Biome tint | client (1.2) | default grass and leaf colour in every biome |

Checked and found intact: the snapshot and outside cache files (state strings with all
properties), viewers who arrive later (`enter_viewer` sends the stored state,
`src/preview/exterior.rs:294-323`), and materialization order: a cell is written with
`NOTIFY_LISTENERS | SKIP_BLOCK_ADDED_CALLBACK` (`src/interior/materialize.rs:1382-1384`), which
skips `placed` (no chest re-pairing) but **not** the neighbour shape updates
(`PC/world/mod.rs:6590-6612` runs them unless `MOVED` or `UPDATE_KNOWN_SHAPE`, and the WIT
`block-flags` has no known-shape flag, `PW/world.wit:243-260`). That is unverified for states a
shape update would change (phase 1 adds the proof).

## 2. Goal and decisions

Ordered by how much a player notices. "Cost" is extra virtual entities and packets against today.

| # | Kind | Decision | Cost |
|---|---|---|---|
| G1 | Double chests (normal, trapped, copper), every facing | **Fix**: pair rule (3.2) for L1-L3, freshness (3.4) for L4 | 0 to +1 entity per pair, inside the cap |
| G2 | Doors, beds, tall plants, small dripleaf, pitcher plant, extended pistons | **Fix**: same pair rule | same |
| G3 | Water, lava, bubble columns | `[R2]` **Fix**: coloured quads at the fluid's real height, merged into rectangles, outer faces only (3.3 mode `quads`, default); stand-in blocks as mode `blocks`; `off` | far fewer entities than today (today every fluid block is an invisible display); a 16x16 pond is 1 entity |
| G4 | `light`, `moving_piston`, fluids in mode `off` | **Fix**: not drawn at all (3.3) | fewer entities |
| G5 | Doors, levers, buttons, lamps and other changes by a click | **Fix**: interaction probe (3.4) | 1 host read per click, 2 ticks later |
| G6 | Fences, walls, panes, bars, stairs, wire, vines, lichen, fire, tripwire, chorus, mushroom, dripleaf, dripstone, bamboo, scaffolding, snowy grass, beds, signs (board), heads, banners (base), shulker boxes, pots, bells, conduits, enchanting table, end portal | **Nothing to do**: the state is passed through and the client draws it by state (1.2). Phase 1 proves the wire data | 0 |
| G7 | Redstone, crops, fluid flow, fire spread (no click) | **Leave**: bounded by the existing scans (L5). `BlockPhysicsEvent` and `BlockFromToEvent` would give instant updates but are forbidden hot events (R6) | 0 |
| G8 | Waterlogged blocks | `[R2]` **Fix in mode `quads`**: a waterlogged cell counts as a water source for the quad mesh, so it adds no entity of its own and the block stays visible inside the water. Mode `blocks`: as revision 1 (block drawn, no water), for the reason given there | 0 (shares the merged quads) |
| G9 | Contents of block entities | `[R2]` **Fix** (3.6): sign and hanging-sign text (both sides, colour, glow), banner patterns, head skins, pot sherds, campfire items, lectern book (approximation). One switch per kind | signs 0-2 text displays; banner / head / pot 0 (the item display replaces the block display); campfire 0-4; lectern 0-1; own cap, never at the cost of a block |
| G12 | Entities: item frames, paintings, armour stands | `[R2]` Armour stands are **already drawn** by the mirrors: `entity_sources` takes every living entity that `is_mirrorable_type` admits (`src/preview/mirrors.rs:635-680`, `crates/wiaj-core/src/preview/mirror.rs:60-77`), spawns the same type scaled (`spawn_npc`, `mirrors.rs:778-803`) and copies equipment (`transfer/mobs.rs:454`). Limb poses are not verified (section 9). Item frames and paintings are **out of reach**: they are not living (skipped at `mirrors.rs:680`), frames are excluded by name (`mirror.rs:65-66`), and the API has no call that returns a frame's item, rotation or facing or a painting's variant: `entity.get-item-stack` answers only for dropped items (`pumpkin-wasm-host/src/entity.rs:849-863`), the `entity` resource has custom data but no NBT read (`PW/world.wit`, resource `entity`), and no event carries them. Needed upstream: an entity NBT read, or typed getters for hanging entities | - |
| G13 | Shelf items, brushable-block item, vault / spawner / trial-spawner contents, beacon beam, lectern page text | `[R2]` **Leave**. Shelf: the vanilla placement depends on each item model's bounding box (`ShelfRenderer.submitItem`, `getModelBoundingBox`), which a server cannot know. Brushable: rare, and the `dusted` state is drawn. Spawners and vaults: spinning client animation. Beam: not a block content. Page text: vanilla does not draw it either | 0 |
| G14 | Chiseled bookshelf, jukebox, flower pots, copper golem statues, enchanting-table book, bell, conduit, shulker boxes | `[R2]` **Nothing to do**: their look is in the block state (`slot_N_occupied`, `has_record`, one block per potted plant, `pose`) or in a state-driven special model (`BuiltInBlockModels.addDefaults`), drawn by the block display today | 0 |
| G10 | Open lids, bell swing, moving piston block | **Leave**: animations driven by block events, not states; a display cannot play them | 0 |
| G11 | Biome tint | **Leave**: the client has no per-display tint | 0 |

### Questions to the owner: all answered

**Owner decision (2026-12-13): Q3, Q4 and Q5 go with the recommendation.** Sign text on by default
with the 8-block range and one switch; lectern book kept, default on; wall banners with patterns
accept the pole stub. Nothing is open; the text below is kept as the record of the alternatives.

`[R2]` Q1 and Q2 of revision 1 are answered (contents in; fluids imitated, glass only as
fallback). New:

- **Q3 Sign text across the jar wall.** With 3.6 a player next to a jar receives the sign text of
  its interior, and an occupant the text of signs around the jar. Recommended (3.7): on by
  default, miniature text only for viewers within `preview.content.text-range` (8 blocks), the
  filtered text where the server stored one, and one switch to turn it off. The stricter
  alternative is off by default.
- **Q4 Lectern book.** No vanilla item or block state draws the open book, so the plan draws the
  book item lying on the slope. Recommended: keep it, default on, judged in the real-client pass;
  drop the kind if it looks wrong.
- **Q5 Wall banners with patterns** get a pole stub of 1/6 block under the cloth, because the
  only model that takes patterns is the standing one (3.6). Recommended: accept; the alternative
  is to leave wall banners in their base colour.

## 3. Design

### 3.1 The form table (`crates/wiaj-core/src/preview/form.rs`, new)

One pure function decides, from a block's name and properties, how a state is drawn. It uses
property names and values, never a list of blocks, so a block Minecraft adds later is covered when
it uses the same properties.

```rust
pub struct Link { pub offset: [i8; 3], pub alone: Option<Vec<(String, String)>> } // alone = properties of the stand-alone look
pub enum FluidKind { Water, Lava }
pub struct Derived { pub link: Option<Link>, pub fluid: Option<(FluidKind, u8 /* level 0..=15 */)> }
pub fn derive(name: &str, props: &[(String, String)], liquid_only: bool) -> Derived;
```

Rules of `derive` (first match; anything else gives `Derived::default()`, today's behaviour):

| Rule | Condition on the properties | `offset` (to the other block) | `alone` |
|---|---|---|---|
| chest | `type` is `left` or `right`, and `facing` is horizontal | `left`: clockwise of `facing` (north to east to south to west); `right`: counter-clockwise (`chests.rs:158-163`) | same properties with `type=single` |
| two-high | `half` is `upper` or `lower` (not `top` / `bottom`) | `lower`: `(0,1,0)`; `upper`: `(0,-1,0)` (`doors.rs:43-44`) | none |
| bed | `part` is `head` or `foot`, and `facing` | `foot`: `facing`; `head`: opposite (`bed.rs:120-124`) | none |
| piston base | `extended=true` and `facing` (six directions) | `facing` | same with `extended=false` |
| piston head | has `short` and `facing` | opposite of `facing` (`piston/piston_head.rs:43`) | none |
| fluid | `liquid_only` (below) and a `level` property; `name` `water` or `bubble_column` is Water (a bubble column counts as level 0), `lava` is Lava | - | - |

`FormTable` (same file) stores per state id: `link: Option<([i8;3], Option<u16>)>` (the `alone`
state id resolved), `fluid: Option<(FluidKind, u8)>`. Unknown ids read as "no link, no fluid". A
link is **mutual** at a position when the state at `pos + offset` has a link whose offset is the
negation; only mutual links count as a pair. `FormTable::record` refuses a link for an occluding
state (defensive; no such state exists in 26.4).

Glue, in `src/interior/palette.rs::ensure_preview_facts` (`:208-240`), outside every lock, once per
distinct state per server run:
- `world::get_block_state_by_id` (already called there; `PW/world.wit:1313`) gives `is-liquid`
  (`:285`) and `outline-shapes` (`:312`). `liquid_only = is_liquid && outline_shapes.is_empty()`:
  true exactly for `water`, `lava` and `bubble_column` in `blocks.json` (kelp and seagrass have
  outline shapes; waterlogged blocks too).
- `world::block_state_to_info` (`PW/world.wit:1268`, already used by `state_to_string`) gives the
  properties; skip the call when `palette::state_to_string` has the string cached.
- `alone` is resolved with `palette::string_to_state` (the safe resolver, `palette.rs:66-124`);
  when it returns `None` the link has no `alone`.
- Cost: at most 3 extra host calls per distinct linked state, 1 per other state, once.

Renderable facts change in the same function:
- `INVISIBLE_BLOCKS = ["light", "moving_piston"]` are added to both undrawn lists;
- `[R2]` a `liquid_only` state is never a block sample in mode `quads` or `off` (the fluid mesh
  of 3.3 draws it, or nothing does); in mode `blocks` it is renderable only when its kind has a
  stand-in configured; an
  unknown `liquid_only` block (a future fluid) is not drawn and logged once.

### 3.2 The pair rule

**Miniature** (`SampleJob`, `sample.rs`). Exposure can never split a pair (each half has a
non-occluding neighbour: the other half), so only the cap does.
- `visit_block` remembers the index of every pushed sample whose state has a link.
- When sampling is done and before the light stage: if any linked sample exists, build a
  `HashSet` of the positions of the linked samples; for each linked sample, the pair is *whole*
  when the snapshot state at `local + offset` is mutual and that position is in the set. A sample
  that is not whole and whose link is mutual in the snapshot (the partner exists but was cut) gets
  `state = alone` when there is one. A sample whose partner does not exist in the world (a lone
  `type=left` chest made with `/setblock`) is left as it is: the real block looks like that too.
- Work units: one per linked sample; no host call.

**Interior preview** (`InteriorJob`, `interior.rs`).
- `OffsetCache` (`interior.rs:97-110`) also builds and caches, per area, a dense index grid over
  the bounding box (`Vec<u32>`, offset to index, `u32::MAX` = not sampled; about 62 KB at radius
  12). `JobParams` carries it as an `Arc`.
- `select`: `shown = visible[i] || (link(state_i) is mutual && renderable(partner) && visible[partner])`.
  This is the promotion: the hidden half of a pair is drawn when the other half is visible. Without
  occlusion (`visible == None`) nothing changes: the exposure test already passes for both.
- After the last block is selected (cap reached or list ended), one pass over the selected linked
  blocks: when the partner is not selected (cap, outside the offsets, outside the world height, a
  skipped offset) and the link is mutual or the partner position is not sampled, `state = alone`
  when there is one.
- `FloorSample`: a linked state is always replaced by its `alone` state (the floor display stands
  for one block under the jar).
- The pair rule does not change the `step_trace` candidates (`interior.rs:913-918`).

In both previews the rewritten state is an ordinary state id: the diff, the wire bytes, later
viewers and plan 17's light (taken by position from the real states) need no change. When the
partner appears later (cap no longer cut, placed), the next sampling yields the pair state and the
existing diff sends one metadata packet per half (`diff.rs:45-49`, `scene.rs:223`).

Config: `preview.blocks.keep-pairs = true`; `false` restores today's behaviour (no promotion, no
rewrite).

### 3.3 Fluids and blocks that draw nothing `[R2: rewritten]`

**What makes water look like water, and what a 26.4 client offers without a resource pack.**

| Property of real water | Block display of another block (rev. 1) | Text-display background quad | Item display |
|---|---|---|---|
| Translucent, no inner faces between water blocks | glass: translucent, but every block has its own frame texture, so a pond is a grid of panes; inner faces culled only by not drawing inner blocks | yes: one flat colour with alpha, only the faces we send | no item model is a plain translucent face; a glass-pane item is a framed sprite |
| Surface at 8/9, lower for flowing levels | a y-scaled cube (texture squashed) | exact height per cell; no slope inside a cell | - |
| Biome tint | none (fixed block colour) | one configurable colour; biome is readable only per chunk resource (`PW/world.wit:720`, `:774`), not worth a host call per quad | - |
| Still / flowing texture and animation | none | none | none |
| Lit like its place | yes (plan 17 override) | yes: the normal text pipeline is light-mapped (`RenderPipelines.text`, variant `affectedByFogAndLight` binds the lightmap sampler) and takes the display's brightness override | yes |
| Entities for a 16x16 pond / a 5x5x5 aquarium | 256 / 98 | **1 / 5** (merged rectangles) | - |
| Risk | none known | faces are one-sided; order against other translucent things is by distance of the display origin (see below) | - |

Nothing on the client draws the water texture outside chunk meshing: `water`, `lava` and
`bubble_column` have empty models (1.2) and `FluidRenderer` is called only by the chunk mesher.
So the animation and the texture are out of reach for any imitation.

Facts used (decompiled 26.4 client):

- `DisplayRenderer.TextDisplayRenderer.submitInner`: after the display's transformation the pose
  is rotated pi about Y, scaled by -0.025 and translated by `(1 - width/2, -height, 0)`; when the
  background colour is not 0 it calls `submitTextBackground(pose, -1, -1, width, height, color,
  mode, light)`. For the text `" "` (width 4, one line, `height = 1*10 - 1 = 9`) the rectangle is,
  in display-local units, `x in [-0.05, 0.075]`, `y in [0, 0.25]`, `z = 0`: 0.125 wide, 0.25 high,
  facing local +z. Scale `(8a, 4b, 1)` gives an `a x b` rectangle whose lower-left corner is at
  local `(-0.4a, 0, 0)`.
- `RenderPipelines.text`: blend `TRANSLUCENT`, no `withCull(false)`, and
  `RenderPipeline.Builder.build` defaults `cull` to `true`: **one-sided**.
- Text submits are translucent submits sorted back to front by the squared camera distance of the
  pose origin (`TranslucentFeatureRenderPhase.sortIndices`,
  `TranslucentSubmit.computeDistanceToCameraSq`).
- Mean of `textures/block/water_still.png` is RGB 177,177,177 alpha 180; times the default water
  tint `0x3F76E4` gives ARGB `B4 2C 52 9E`. Mean of `lava_still.png` is `FF D4 5A 12`.

**Decision.** `preview.fluids.mode`:

| Mode | Draws | Default |
|---|---|---|
| `quads` | text-display quads as below | **yes** |
| `blocks` | revision 1: stand-in block per surface fluid block, y scale `n/9`; `preview.fluids.water-block = "minecraft:blue_stained_glass"`, `preview.fluids.lava-block = "minecraft:magma_block"`, `""` hides that fluid | fallback when the real-client pass finds a sorting or shader-mod problem with quads |
| `off` | nothing, and no wasted entities | |

**Quad mode.**

- Fluid cells: a state with `Derived.fluid` (3.1). `[R2]` `derive` also reports `fluid =
  Water` with level 0 for every state with `waterlogged=true` and for the always-wet plants
  (`seagrass`, `tall_seagrass`, `kelp`, `kelp_plant`; found by `is_liquid` without `liquid_only`).
  Those cells also keep their block display.
- Height: `n = 8 - level` for level 0-7, `8` for level >= 8, `9` when the cell above is the same
  fluid kind; the surface is at `n/9` (vanilla `FlowingFluid.getOwnHeight`).
- Faces (new pure module `crates/wiaj-core/src/preview/fluid_mesh.rs`):
  - top: when the cell above is not the same fluid and not occluding, at `y + n/9`;
  - four sides: toward a horizontal neighbour that is not occluding and whose fluid height `m`
    (0 when it is not the same fluid) is lower: the strip from `m/9` to `n/9`, moved 0.001 of a
    block inward so it never lies in the plane of a glass wall;
  - no bottom face, no inner face. A neighbour outside the sampled data counts as air.
- Merging: faces of the same kind, plane, height range, fluid and light value are merged greedily
  into rectangles of at most 16x16 blocks. The result is a list of
  `Quad { origin: [f32;3], size: [f32;2], face: Up|North|South|East|West, fluid, light }` in block
  units of the source volume.
- One quad is one text display: text `" "` (network NBT string tag), background colour, style
  flags 0 (no shadow, not see-through, no default background), billboard fixed, view range as the
  blocks. Transformation for block size `u` (`1/S` or `S`) and the preview's block-to-world
  mapping `B`: left rotation `q(face)` = identity (South, +z), `R_y(180)` (North), `R_y(90)`
  (East), `R_y(-90)` (West), `R_x(-90)` (Up); scale `(8a*u, 4b*u, 1)`; translation =
  `B(lower-left corner of the rectangle as seen from outside) + q * (0.4a*u, 0, 0)`.
- Colour: `preview.fluids.water-color = "B42C529E"`, `preview.fluids.lava-color = "FFD45A12"`
  (AARRGGBB). Side faces are darkened like block faces: north/south x0.8, east/west x0.6 on RGB.
  Those two factors are from memory of vanilla face shading and **must be read from the client**
  in phase 1 (section 9).
- Light: the quad takes the light of its cells through plan 17's brightness override (metadata
  index 16); lava is sent at block light 15.
- New entity kinds in `wire.rs`: `R_TEXT_DISPLAY = 137`, `R_ITEM_DISPLAY = 75` (ids from
  `pumpkin-data/src/generated/entity_type.rs`, next to `R_BLOCK_DISPLAY = 15` at `wire.rs:39`);
  text display metadata `pumpkin-data/src/generated/tracked_data.rs:18532`: text 23 (type
  `COMPONENT`, id 5), line width 24, background 25 (`INT`), opacity 26, flags 27; left rotation
  13 (type `QUATERNION`, id 40, `meta_data_type.rs:40`).
- Scene and diff: quads are scene items keyed by `(face, origin, size)`. A changed mesh removes
  and adds the quads that differ; a colour or light change is one metadata packet.
- Budget: quads count against `max-blocks` like blocks and are selected first among translucent
  items (they are few).

What the imitation does not do: no texture, no animation, no slope inside a cell, no biome tint,
nothing seen from below or from inside the water (one-sided). All stated in the README.

**Not drawn at all**, unchanged from revision 1: `INVISIBLE_BLOCKS`, and fluids in mode `off`. In
mode `blocks` the rules of revision 1 hold: `Sample` / `OutsideSample` get `shape: u8` (`0` = an
ordinary block), the transforms multiply only the y scale, a shape change is remove plus add
(`diff.rs:45-49`, `scene.rs:219-222`), surface blocks only, waterlogged blocks without water.

### 3.4 Freshness of neighbour states

All in `src/interior/scanner.rs`, `src/listener/interact.rs`, `src/tick/`.

1. **Border-aware hot marking.** `mark_block_hot` also queues the neighbouring section on every
   axis where the block's local coordinate `& 15` is 0 or 15, when that section is one of
   `Snapshot::section_keys_for_geo` (at most 3 more sections; the queue cap and the scan budget
   are unchanged).
2. **Second look.** Every section queued by an event is queued once more 2 ticks later
   (`JarScanCursor` gets `recheck: VecDeque<([i16;3], u64)>`, cap 64, moved into `hot` by
   `tick_scan` when due). This closes the gap between the event and the write.
3. **Interaction probe.** In `JarInteractHandler` (`listener/interact.rs:46`), for
   `InteractAction::RightClickBlock` with a `clicked_pos` (`PW/event.wit:190-198`), after the
   existing logic and only when the event is not cancelled: queue
   `run_later(2, Job::ProbeBlock { world, pos })` (the tick's delayed-job queue, R7), deduplicated
   per position per tick. The job reads the one block state (`get_block_state_id`, chunk loaded
   check first, R3):
   - position inside a placed jar's interior cell: compare with `snapshot.get(local)`; when it
     differs call `mark_block_hot` (with rules 1 and 2);
   - position inside the sampling box of an interior scene (`InScene::contains_block`, as used by
     `transport_block`, `src/preview/interior.rs:455-465`) and `hooks::preview::active()`: compare with the scene's
     `prev_states` at that offset; when it differs call `hooks::preview::transport_block`.
   An unchanged block costs one host read and nothing else. No new event is registered.

Result: a second chest placed next to the first, a door opened, a lever pulled reach the snapshot
within about 3 ticks plus the scan of one section, then the existing `block-update-ticks`
coalescing and packet budget apply.

### 3.5 Budgets and caps `[R2: extended]`

- `[R2]` Two new virtual entity kinds (text display, item display), sent with the packets the
  previews already use (`CSpawnEntity`, `CSetEntityMetadata`, `CRemoveEntities`); one new event
  (`sign-change-event`, rare, handler queues a position only); no host call per display per tick.
- Entities: pairs +0 or +1 (promotion) and never above `max-blocks`; fluids and invisible blocks
  reduce the count (quads far more than stand-in blocks); contents as in 3.6.3. At the cap a pair
  is never drawn as a cut half: the surviving half becomes its stand-alone state.
- Packets: a pair completing or breaking is 1 metadata packet per half per viewer; a changed
  fluid mesh is one remove and one spawn (3 packet units) per changed quad per viewer; a changed
  content is 1 metadata packet. All coalesced by `block-update-ticks` and paced by
  `performance.packets-per-tick`.
- Time: the pair pass, the index grid, the fluid mesh and the content parser are pure and counted
  in the job's work units; the probe is one read. `performance.max-millis-per-tick` is not
  touched.

### 3.6 Contents of block entities `[R2: new]`

#### 3.6.1 Where the data comes from

- `world.get-block-entity-nbt(pos) -> option<list<u8>>` (`PW/world.wit:1159`). The host writes
  the block entity with `write_internal`, adds the custom data and returns unnamed-root binary
  NBT (`pumpkin-wasm-host/src/world.rs:1413-1452`).
- Layouts on Pumpkin 0.3.0 (`PC/block/entities/`):

| Kind | NBT read | Source |
|---|---|---|
| Sign, hanging sign | `front_text`, `back_text`: `messages` (4 text components as NBT), `filtered_messages` (only when different), `color` (dye name), `has_glowing_text` | `sign.rs:116-146`, `:380-391` |
| Banner | `patterns`: list of `{pattern, color}` | `banner.rs:35-58` |
| Head | `profile` compound | `skull.rs:27`, `:46-50` |
| Decorated pot | `sherds` (4 item ids) | `decorated_pot.rs:65-106` |
| Campfire | `Items`: item NBT plus `Slot` | `campfire.rs:262-298` |
| Lectern | `Book` item NBT | `lectern.rs:60-104` |

- **Miniature**: the snapshot already holds this NBT per position (`snap.set_block_entity`,
  `src/interior/scanner.rs:839-846`, at most `MAX_BE_NBT_READS_PER_TICK = 64`), on disk with the
  snapshot. So contents work while the interior is unloaded, with no new read. One defect to fix:
  a change of NBT alone does not dirty the miniature, because only `blocks_changed || be_pruned`
  calls `preview_hooks::section_changed` (`scanner.rs:812-822`). `set_block_entity` already
  returns whether the bytes changed (`crates/wiaj-core/src/snapshot.rs:852-860`); use it.
- **Interior preview**: no block-entity data exists outside the jar today, and the outside cache
  (`WJO1`, `preview/outside_cache.rs:10-12`) stores none. New: after `select`, for the selected
  samples whose state is a content kind (table below), nearest first, read the NBT with at most
  `MAX_CONTENT_READS_PER_TICK = 16` host calls per tick (chunk-loaded check first, R3), parse it
  and keep only the **content record**. The cache becomes `WJO2`: the `WJO1` body followed by a
  content table `(offset index u32, record length u16, record)`. A `WJO1` file is read as a cache
  without contents. Raw NBT of the outside world is never stored.
- **Parsing** is pure: `crates/wiaj-core/src/preview/content.rs`, with a small bounded NBT reader
  (`wiaj-core` has none today and depends on no NBT crate, `crates/wiaj-core/Cargo.toml`): depth
  <= 16, nodes <= 4096, input <= 64 KiB, every failure is "no content", never a panic.

```rust
pub enum Content {
    Sign { front: Option<SignSide>, back: Option<SignSide>, hanging: bool },
    Banner { layers: Vec<(String /*pattern id*/, u8 /*dye*/)> },   // <= 16 layers
    Head { profile: Profile },             // name, uuid, properties (value, signature)
    Pot { sherds: [Option<String>; 4] },   // back, left, right, front
    Campfire { items: [Option<ItemRef>; 4] },
    Lectern { book: ItemRef },
}
pub struct SignSide { lines: [Vec<u8>; 4] /*NBT tag bytes*/, dye: u8, glowing: bool }
pub struct ItemRef { id: String, dyed_color: Option<i32>, glint: bool }
```

- Which states are content kinds is derived, not listed by hand: `derive` (3.1) gets
  `content: Option<ContentKind>` from the block name pattern and properties (`*_sign`,
  `*_wall_sign`, `*_hanging_sign`, `*_wall_hanging_sign`; `*_banner`, `*_wall_banner`;
  `player_head`, `player_wall_head`; `decorated_pot`; `campfire`, `soul_campfire`; `lectern` with
  `has_book=true`). The registry selftest of phase 2 fails and names the block when a block has a
  `rotation` 0-15 property or a name ending in `sign`, `banner`, `head` or `skull` and no rule
  claims or explicitly excludes it.

#### 3.6.2 What is drawn, with the vanilla numbers

Conventions: `B` maps block-local coordinates of the source block to the world for this preview
(translation plus uniform scale `u`, as the block display beside it). A display is given as
translation `t`, left rotation `q`, scale `s`; `t` is `B` applied to the stated block-local
point. `R_y(a)` is a rotation by `a` degrees about +y. Every display carries the brightness
override of its block (plan 17) and the blocks' view range.

Client facts used for all item displays: `DisplayRenderer.ItemDisplayRenderer.submitInner`
rotates pi about Y, then `ItemStackRenderState.LayerRenderState.submit` applies the display
context transform (`ItemTransform.apply`; for `NONE` only `translate(-0.5,-0.5,-0.5)`) and the
item model's own `transformation` (`SpecialModelWrapper`, from `assets/minecraft/items/*.json`).
`ItemDisplayContext` ordinals: `NONE` 0, `FIXED` 8. Item display metadata
(`tracked_data.rs:10413`): item stack 23 (type `ITEM_STACK`, id 7), display context 24.

**Signs** (`StandingSignRenderer.textTransformation`, `AbstractSignRenderer.submitSignText`,
`SignBlockEntity.TEXT_LINE_HEIGHT = 10`, `MAX_TEXT_LINE_WIDTH = 90`): vanilla draws line `i` at
`x = -width/2`, `y = 10 i - 20` under
`T(0.5,0.5,0.5) R_y(-a) [wall: T(0,-0.3125,-0.4375)] [back: R_y(180)] T(0, 0.33333334, 0.046666667) S(g,-g,g)`,
`g = 0.010416667`; `a = 22.5 * rotation` (standing) or south 0, west 90, north 180, east 270
(wall, `Direction.toYRot`).
One text display per side that has a non-empty line: the four lines joined by line breaks
(always four, so the height is 39), centred, line width 100000 (no wrapping), background 0, no
shadow. `q = R_y(-a)` (front) or `R_y(-a + 180)` (back), `s = u * 0.41666667` (= `g / 0.025`),
`t = B(F(-g, -19 g, 0))` where `F` is the chain above without the final scale.
Numbers for the unit tests (`u = 1`, block at the origin): standing, rotation 0, front:
`t = (0.4895833, 0.6354167, 0.5466667)`; wall, facing south, front:
`t = (0.4895833, 0.3229167, 0.1091667)`; both `s = 0.4166667`.

**Hanging signs** (`HangingSignRenderer.textTransformation`, `HangingSignBlockEntity`: line
height 9, width 60):
`T(0.5,0.9375,0.5) R_y(-a) T(0,-0.3125,0) [back: R_y(180)] T(0,-0.32,0.073) S(h,-h,h)`,
`h = 0.0140625`. Same display, `s = u * (0.5625, 0.50625, 0.5625)`, `t = B(F(-h, -17.1 h, 0))`.
The y scale is 0.9 of x so that the display's 10-pixel line step equals the sign's 9; glyphs are
10 % shorter than vanilla. Test number (rotation 0, front): `t = (0.4859375, 0.06453125, 0.573)`.

**Sign colour and glow** (`AbstractSignRenderer`): normal text is the dye's text colour with RGB
x0.4 (`ARGB.scaleRGB(c, 0.4)`), glowing text is the full colour at light 15/15. The sixteen
colours go into a table in `content.rs` in dye order (white `FFFFFF`, orange `FF681F`, magenta
`FF00FF`, light blue `9AC0CD`, yellow `FFFF00`, lime `BFFF00`, pink `FF69B4`, gray `808080`,
light gray `D3D3D3`, cyan `00FFFF`, purple `A020F0`, blue `0000FF`, brown `8B4513`, green
`00FF00`, red `FF0000`, black `000000`). The text component is
`{text:"", color:"#RRGGBB", extra:[{..line 0..},{text:"\n"},{..line 1..}, ...]}`; a line that is
a plain string is wrapped as `{text: s}` so the list holds compounds only; a line's own colours
win, as in vanilla. Waxing changes nothing. Not reproduced: the glow **outline** (drawn by the
sign renderer only within 16 blocks, no text-display equivalent) and truncation of a line wider
than the board (only signs written by command can be that wide; such a line overhangs).

**Heads with a profile** (`SkullBlockRenderer.createGroundTransformation` /
`createWallTransformation`, `items/player_head.json`): the block display draws the default skin
(`BuiltInBlockModels.createPlayerHead`, no profile). Replace it by an item display of
`player_head` with the `profile` component (id 73,
`pumpkin-data/src/generated/data_component.rs:79`), context `NONE`. Because the item's own
transformation is `T(0.5,0,0.5) R_x(180)`, the same renderer lands exactly on the block's with:
standing: point `(0.5, 0.5, 0.5)`, `q = R_y(-22.5 * rotation)`, `s = u`;
wall, facing `f`: point `(0.5 - 0.25 fx, 0.75, 0.5 - 0.25 fz)`, `q = R_y(-yRot(opposite f))`,
`s = u`. The profile bytes are the `ResolvableProfile` stream codec, the one `MetaBuilder::profile`
already writes for mannequins (`crates/wiaj-core/src/preview/wire.rs:193`, `:237`). A head without
a profile, and mob heads, stay block displays.

**Banners with patterns** (`BannerRenderer.modelTransformation`: `T(0.5,0,0.5) R_y(-a) S(2/3,-2/3,-2/3)`;
`items/*_banner.json` carries the same translation and scale): replace the block display by an
item display of the banner item of that colour with `banner_patterns` (id 75), context `NONE`:
point `(0.5, 0.5, 0.5)`, `q = R_y(-a + 180)`, `s = u`. Wall banners: the item model is always the
standing one (`BannerSpecialRenderer.Unbaked`, `attachment` defaults to `GROUND`), whose cloth
hangs at model `(0, -44, 0)` where the wall model has `(0, -20.5, 10.5)` (`BannerFlagModel`,
`BannerModel`). Shifting the item by that difference puts cloth and bar exactly on the wall
banner's; the pole ends up behind the cloth and shows 4 model pixels (1/6 block) below it (Q5).
Extra offset in the banner's frame before `q`: `(0, -0.9791667, -0.4375)`.
Pattern bytes (`BannerPatternLayers.STREAM_CODEC`, `BannerPattern.STREAM_CODEC =
ByteBufCodecs.holder(.., DIRECT_STREAM_CODEC)`): count, then per layer the holder in its
**direct** form (VarInt 0, asset id, translation key) and the dye id. The direct form needs no
registry order. Note: Pumpkin's own encoder writes `VarInt(0)` and no body
(`pumpkin-protocol/src/codec/data_component.rs:3055-3063`), so the bot must decode this component
itself and must not use that decoder. A banner without patterns stays a block display. The cloth
does not wave (special models are drawn at phase 0).

**Decorated pots with sherds**: replace the block display by an item display of `decorated_pot`
with `pot_decorations` (id 77; `PotDecorations.STREAM_CODEC`: four optional item templates, each
item id, count, empty patch), context `NONE`. `items/decorated_pot.json` has no transformation,
so `t, q` follow from `D = B * P(facing) * T(0.5,0.5,0.5) * R_y(180)` with
`P = DecoratedPotRenderer.modelTransformation(facing)`; its numbers were not extracted (section
9) and are the first step of phase 8.

**Campfire items** (`CampfireRenderer.submit`): per slot 0-3 with an item, an item display in
context `FIXED`; vanilla chain
`T(0.5, 0.44921875, 0.5) R_y(-yRot(d)) R_x(90) T(-0.3125,-0.3125,0) S(0.375)` with
`d = Direction.from2DDataValue((slot + facing2d) % 4)`. Display: point = that chain applied to
the origin, `q = R_y(-yRot(d)) R_x(90) R_y(180)`, `s = 0.375 u`.

**Lectern book** (approximation, Q4): vanilla draws an open-book model
(`LecternRenderer.submit`: `T(0.5,1.0625,0.5) R_y(-yRot) R_z(67.5) T(0,-0.125,0)`), which no item
or block state offers. Draw the stored book item in context `FIXED` lying on the slope: same
anchor, `q = R_y(-yRot) R_z(67.5) R_x(90)` as the starting value, `s = 0.5 u`. The bot proves the
item and the anchor; the look is a checklist item.

**Items on the wire.** `ItemRef` becomes: count 1, item id, component patch. There is **no call
that gives an item's numeric id** (`PW/item-stack.wit` has only `get-registry-key`, `:39`), and
entity metadata is hand-written bytes (`UPSTREAM P2`, `src/preview/virtual_.rs:130-143`). So:
a generated table `crates/wiaj-core/src/preview/item_ids.rs` (name to id, from
`.reference/pumpkin-0.3/assets/items.json`, written by `tools/preview-audit/gen_item_ids.py`),
in the same spirit as the entity type ids already fixed in `wire.rs:39-59`. Proof without a
human: a unit test in `tools/wiaj-bot` (which depends on `pumpkin-data` of the same tag,
`tools/wiaj-bot/Cargo.toml:19-22`, and gains a dev-dependency on `wiaj-core`) compares the whole
table with `pumpkin_data::item::Item`. An item the table does not know is not drawn. Components
sent: `profile`, `banner_patterns`, `pot_decorations`, and for campfire and lectern items
`dyed_color` (an `i32`, `data_component.rs:420-424`) and `enchantment_glint_override` when the
item has enchantments; everything else is dropped (the base model is shown).

**Why not the typed display API.** `PW/display.wit` has `item-display-entity.set-item` and
`text-display-entity.set-text`, which would remove all hand-written bytes. They work on real
entities (`from-entity(borrow<entity>)`): seen by every player, saved with the chunk, no
per-viewer detail or caps (`UPSTREAM E6`). The previews are virtual per-viewer entities for
exactly that reason; contents stay in that model.

#### 3.6.3 Cost, caps, priority, switches

| Key | Default | Meaning |
|---|---|---|
| `preview.content.signs` | `true` | sign and hanging-sign text |
| `preview.content.banners` | `true` | patterns |
| `preview.content.heads` | `true` | skins |
| `preview.content.pots` | `true` | sherds |
| `preview.content.campfires` | `true` | items |
| `preview.content.lecterns` | `true` | book |
| `preview.content.max-entities` | `128` | extra displays per scene (text displays, campfire and lectern items) |
| `preview.content.text-range` | `8` | miniature only: sign text is sent to viewers within this many blocks of the jar; `0` = never |
| `preview.content.max-text-bytes` | `1024` | a sign side whose component is larger is sent as plain text cut to 4 x 64 characters |

- **Block before content**: banner, head and pot contents replace the block's own display, so
  they cost no entity and need no priority. The others have their own cap and are never taken
  from `max-blocks`, so no block is lost to a content. A content whose block was not selected
  (culled, out of range, over the block cap) is not drawn.
- **Nearer before farther**: within the content cap, by distance to the nearest viewer
  (miniature, the measure the mirrors use, `nearest_viewer_dist`, `mirrors.rs:509`) or to the jar
  (interior preview, the order blocks are already selected in). Among equals: signs, then
  campfires, then lecterns.
- Packets: one spawn and one metadata packet per content display per viewer, through the same
  outbox and `performance.packets-per-tick`. A changed content is one metadata packet.
- Host calls: miniature none (snapshot). Interior preview at most 16 NBT reads per tick, only for
  selected content blocks, re-read round robin (a full cycle of 128 contents takes 8 ticks).

#### 3.6.4 Updates while someone watches

| Change | How it is noticed | Result |
|---|---|---|
| Sign edited | `sign-change-event` (`PW/event.wit:1483-1490`; fired from `PC/entity/player.rs:3081-3096`, before the text is written; reaches plugins, `pumpkin-wasm-host/src/events/mod.rs:629-631`). The handler only queues the position: inside a jar `mark_block_hot`, outside the content re-read, both with the 2-tick second look of 3.4 | new text within about 3 ticks plus the scan, 1 metadata packet per side |
| Sign dyed, glow ink, banner or head placed, campfire item added, book put on a lectern | right click or place: the interaction probe of 3.4, extended: for a content kind it also compares the hash of the content record | same |
| Campfire finishes cooking, item removed by a hopper or by fire going out | no event: the scanner's round robin (miniature), the content re-read cycle (interior preview) | within seconds |
| Page turned | not drawn | nothing |
| Block broken | the block's sample disappears; its content goes with it | 1 remove |

### 3.7 Privacy and abuse `[R2: new]`

What changes: sign text and items become data on the wire for players on the other side of the
jar wall. Banner patterns, sherds and campfire items say nothing private; head skins are public
profile data. Sign text is the case that matters.

- **Compared with vanilla**: a vanilla server sends every sign's text with the chunk to every
  client in view distance, whether or not the sign is in sight. So an occupant receiving the
  signs around the jar (within `preview.interior.outside-radius`, and only those of drawn blocks)
  gets less than they would standing there. New is the other direction: a player beside a jar
  receives the signs inside it without having entered. A jar is glass and its blocks are already
  shown; the text adds what a look through the glass would show at that size.
- **Rules**: (1) only contents of blocks the preview draws are sent (occlusion and caps apply
  first); (2) miniature sign text only to viewers within `preview.content.text-range` of the jar
  (8 blocks: about where 1/S text can be read at all), and removed again when they leave it;
  (3) when a side has `filtered_messages`, those are used for everyone, since the server cannot
  know a client's filter setting; (4) `preview.content.signs = false` removes text in both
  directions; every kind has its switch.
- **Abuse**: a wall of signs with heavy components is bounded by `max-entities`,
  `max-text-bytes`, the NBT reader's limits and the packet budget. Click and hover events inside
  a sign's components have no effect in a text display. Text is not chat and is not signed, so
  nothing reportable is forged. A sign outside is shown S times larger to occupants, like every
  block; no extra rule.
- **Not exposed**: container contents, book pages, the raw NBT (only the content record leaves
  the parser, and only that is cached on disk).

## 4. Rules

Carried over from plan 17 section 3 (verbatim except the scratch directory and the branch line):

- Read `AGENTS.md` and both skills first. API names come from `.reference/pumpkin-0.3`, never from
  memory. Prefer the native API over raw packets; a raw packet only with proof that no call exists.
- **Never write to `/tmp`.** Scratch goes to `~/.cache/wiaj-scratch/plan18/` or `target/`.
- Always `--release`, never `cargo clean`. Never end a process by name.
- Work on the branch plan 17 was implemented on (`preview-lighting`), after its last commit; commit
  after every phase with the git identity already configured in the repo, do not push. No personal
  names or home paths in commits, docs or fixtures.
- Pure logic in `wiaj-core` with unit tests; the plugin stays thin glue.
- Do not touch `playtest/` (the owner is playing there) and do not start a server on 25565.

Added for this plan: where this plan and plan 17 touch the same code, plan 17's result is the
base and is not redone: `Sample` (`sample.rs`, light field), `diff` (`diff.rs`, light compare),
`block_change_metadata` (`wire.rs`), `ensure_preview_facts` (`palette.rs`, light facts),
`exterior_block_transform` (`transform.rs`, gaps), `OutsideSample` / `InteriorItem` / `entity_of`
(interior light, phase 3 of plan 17).

## 5. Edge cases

| Case | Decision |
|---|---|
| Double chest, each of the 4 facings, left and right, trapped, copper (8 kinds) | Drawn from the two real states; phase 1 proves all on the wire |
| Half of a pair cut by the miniature cap | The drawn half becomes `type=single` (chest) or `extended=false` (piston); door, bed, tall plant halves stay as they are (no stand-alone state exists); the truncation warning is already logged |
| Half hidden by occlusion culling (interior preview) | Both halves are drawn (promotion) |
| Half outside the radius, above or below the world, under the jar (floor), or cut by the interior cap | The drawn half becomes its stand-alone state |
| Second chest placed while someone watches | 3.4 rules 1-2: both halves change state within a few ticks; 1 metadata packet per half |
| One half broken while someone watches | The server turns the other half to `single` (`chests.rs:423-445`); the scan sees both changes; 1 remove and 1 metadata packet |
| A lone `type=left` chest (made with `/setblock`, debug stick) | Drawn as the world has it; the link is not mutual, so no rule applies |
| Two different chest blocks whose states point at each other (chest left, trapped chest right, by `/setblock`) | Treated as a pair and drawn as the world has it |
| Neighbour shape changes without a block change at that position (fence next to a new block, stairs corner, wire) | The scanner reads whole sections, the interior job the whole area; border-aware marking covers the neighbour in the next section |
| Pair across a section border or a chunk border of the interior | Same: rule 1 queues the neighbour section; snapshot positions are continuous across both |
| Pair across two cells of a combined jar | One snapshot, sampled as one volume: nothing special; a cap cut is the cap case |
| Pair across the grid cell border of two jars | Impossible: cells are separated by `interior.cell-gap` >= 2 and the shell |
| Block against the shell or barrier | The barrier is not occluding and not a fluid: the block and a fluid's face stay drawn, as seen through the glass; a chest cannot pair into the shell |
| Scale: miniature `1/S`, interior preview `S` | `[R2]` Rewritten states are ordinary displays; quads and content displays use the same block mapping `B` and brightness override as the block beside them (plan 17), so every number of 3.3 and 3.6.2 is in block units times `u` |
| Fluid level changes every few ticks (flowing) | `[R2]` Coalesced by `block-update-ticks`; the mesh is rebuilt and only quads that differ are removed and spawned; paced by the packet budget |
| Fluid above a fluid (waterfall, deep water) | Full height; no top face, no inner faces |
| Waterlogged stairs, fences, kelp, seagrass | `[R2]` Mode `quads`: the cell is water for the mesh and the block is drawn inside it. Mode `blocks`: drawn as the block, no water; next to open water the water's face toward them is drawn |
| Viewer arrives later | Gets the stored (possibly rewritten) state and shape with the spawn |
| Config reload changes `preview.blocks.*`, `preview.fluids.*`, `preview.content.*` | Scenes are dropped and rebuilt as for the other preview keys |
| Clients not on 26.4 | Pumpkin 0.3.0 admits protocol 778 only. Behind a version translator, 26.1-26.3 draw by state as well; 1.21.x draws chests per block (single, default facing): not handled |
| Bedrock players | No display entities (`as_java()` is `None`); nothing changes |
| Unknown block, unknown property, state the host does not know | `derive` returns no link and no fluid: drawn exactly as today. An unknown fluid-only block is hidden and logged once. Never a panic: all lookups are `Option` |
| Minecraft adds a block | Chest-like, two-high, bed-like and piston-like blocks are found by their properties; the selftest of phase 2 fails and names the block when a state has `type=left/right`, `half=upper/lower`, `part=head/foot` or `extended=true` and `derive` gives no link, when a fluid-only block is not `water`, `lava` or `bubble_column`, or when a name of `INVISIBLE_BLOCKS` no longer resolves. A new block with an empty model can only be found from client assets: the script in the appendix |
| Materialization changes a state | Phase 1 measures it. If states differ after a round trip, add a verify pass at the end of a cell's content writes that rewrites every position whose state differs from the snapshot (same flags), and say so in the report |
| `[R2]` Fluid seen from below or from inside | Not drawn (one-sided quads); stated limit |
| `[R2]` Fluid behind a glass wall, or against the jar's shell | Side quads are 0.001 block inside the cell, so they never share a plane with the wall |
| `[R2]` Two fluid levels side by side (flowing water) | Each cell has its top quad at its own height; the higher one gets the strip between the two heights; no slope |
| `[R2]` Water next to lava | Two meshes; each draws its face toward the other (different fluid counts as not the same fluid) |
| `[R2]` Bubble column | Water, level 0 |
| `[R2]` A quad larger than 16x16, or cells with different light | Split; one light value per quad |
| `[R2]` Fluid body cut by the cap or the sampled volume | Outside counts as air: a side face is drawn at the cut |
| `[R2]` Mode changed by reload, colour not parseable | Scenes are rebuilt; a bad colour falls back to the default with a warning |
| `[R2]` Sign with all lines empty; one side empty | No display for an empty side; nothing for an empty sign |
| `[R2]` Sign line with its own colours, bold, a translation or a click event | Sent as stored; the client styles it as on a sign; click and hover do nothing in a text display |
| `[R2]` Sign line wider than the board (written by command) | Overhangs (vanilla cuts it); `max-text-bytes` bounds the size |
| `[R2]` Glowing sign | Full colour at light 15/15; no outline (stated limit) |
| `[R2]` Sign in the miniature, viewer beyond `text-range`, then walking closer or away | Text displays are spawned for that viewer on entering the range and removed on leaving it; blocks unaffected |
| `[R2]` Sign being edited while watched | The old text stays until the edit is confirmed; then one metadata packet per side |
| `[R2]` Sign edit cancelled by another plugin | The event fires before the write; the second look reads the unchanged NBT: nothing is sent |
| `[R2]` Head without a profile, mob head | Block display, as today |
| `[R2]` Head whose profile has only a name (no textures) | Sent as is; the client resolves it or shows the default skin |
| `[R2]` Banner without patterns | Block display, as today |
| `[R2]` Banner with more than 16 layers or an unknown dye | Layers after the 16th are dropped; an unknown dye drops that layer |
| `[R2]` Pattern from a data pack | Direct holder with the stored asset id; a client without that texture draws the missing texture, as it would on the real banner |
| `[R2]` Item the id table does not know (newer server data, modded item) | That content is not drawn; logged once per item name |
| `[R2]` Campfire unlit, or soul campfire | Same placement; items drawn |
| `[R2]` Content on a block the preview does not draw (culled, over the cap, out of range) | Not drawn and not read |
| `[R2]` Content cap reached | Nearest first (3.6.3); blocks are never dropped for contents |
| `[R2]` Block entity NBT missing, malformed, deeper than 16 or larger than 64 KiB | No content; the block is drawn by its state; never a panic |
| `[R2]` Interior unloaded | Miniature contents come from the snapshot's stored NBT; unchanged until the next scan |
| `[R2]` Outside chunk unloaded | No read (R3); the content of the cache (`WJO2`) is shown, as its blocks are |
| `[R2]` Old `WJO1` cache file | Read without contents; contents appear after the first read cycle; rewritten as `WJO2` |
| `[R2]` Viewer arrives later | Gets the content displays with the spawn, subject to the text range |
| `[R2]` Combined jars | Contents are positioned with the same translation as their block; nothing is rotated |
| `[R2]` Item frame, painting | Not drawn (G12); the wall behind is |
| `[R2]` Armour stand | A mirror, not part of this plan |

## 6. Phases (one commit each) `[R2: renumbered, 6-9 new]`

1. **Proof.** Bot: `expect_display_state <block[key=value,...]> <cmp> <n> [timeout]` (properties
   from `pumpkin-data`, as `block_name` in `tools/wiaj-bot/src/net.rs:792`) and
   `expect_display_box <block> <sx> <sy> <sz> [tol]`. Scenario `preview_states.scn`: inside a jar,
   `setblock` a double chest in each facing, a trapped pair, a fence run, corner stairs, a door, a
   bed, a wall sign, a player head, water and lava; leave; assert every state on the wire, and
   assert today's defects (displays of `water` exist; with `# config:
   preview.exterior.max-blocks=<n>` a `type=left` chest without its partner; no text display, no
   item display). Selftest `materialize_states`: a snapshot with those states, materialized and
   scanned back, must be equal state for state. `[R2]` Also in this phase, as notes in the commit
   message: the quaternion and text-component metadata encodings read from
   `pumpkin-protocol` (types 40 and 5), the face-shade factors read from the client, and the
   front side of a text display (section 9).
2. **Form table and the miniature.** `form.rs` with unit tests for every rule and facing, the
   palette glue, `INVISIBLE_BLOCKS`, the pair pass in `SampleJob`, `keep-pairs`. Selftests
   `preview_forms` (chest, door, bed, piston states resolve to the expected offset and `alone`)
   and `preview_forms_registry` (ids from 1 until `get_block_state_by_id` returns `None`; the
   checks of the "Minecraft adds a block" row, `[R2]` and the content-kind check of 3.6.1).
3. **Interior preview.** Index grid, promotion, stand-alone rewrite, floor rule; unit tests with a
   hand-made occlusion result. Scenario `preview_states_interior.scn`: pairs outside a jar, one
   half behind an opaque wall, one pair at the radius edge.
4. **Fluids** `[R2]`. `fluid_mesh.rs` with unit tests: levels 0-15, covered, falling; a 16x16
   pond is 1 top quad; a 3x3x3 body in the open is 1 top and 4 side quads; a body behind glass has
   its sides 0.001 inside; a step between two levels gives the strip between them; a waterlogged
   slab joins the mesh; a 17x1 run splits in two. The text-display wire kind in `wire.rs` (unit
   test of the bytes against a hand-computed packet), quads in both samplers, the three modes and
   the colour keys. Bot: `expect_quad <water|lava> <cmp> <n>`, `expect_quad_box <x> <y> <z> <a>
   <b> <face> [tol]` (decodes background colour, scale, rotation, translation). Scenario
   `preview_fluids.scn`: a 4x4 pond, a lava cell, a waterlogged slab; assert 1 water quad of 4x4
   at the right height, the lava colour and light 15, no display of `water`; the same scenario
   with `# config: preview.fluids.mode=blocks` asserts the stand-ins and their y size, and with
   `off` nothing.
5. **Freshness.** Rules 1-3 of 3.4 with unit tests for the section arithmetic and the recheck
   queue. Two-bot scenario `preview_states_live` (`.scn` + `.bot2`): bot A inside places a second
   chest with `use_on`, opens a door, breaks one chest; bot B outside sees `type=left` and
   `type=right`, the open door, then `type=single`, each within 1 s.
6. **Content data** `[R2]`. `content.rs`: NBT reader, records, kind derivation, record codec;
   unit tests with NBT fixtures built in the test (each kind, both sign sides, filtered messages,
   16 pattern layers, a truncated and an oversized input, depth 17). Scanner: dirty on NBT change.
   Interior: budgeted reads, `WJO2` with round-trip and `WJO1` compatibility tests. Selftest
   `content_roundtrip`: place a sign, a banner with a pattern and a head with a profile through
   `set-block-entity-nbt` (`PW/world.wit:1163`), read back, parse, compare. No display yet.
7. **Signs** `[R2]`. Transform maths in `wiaj-core` with the numbers of 3.6.2 (all 16 rotations,
   4 wall facings, both sides, hanging) as unit tests, tolerance 1e-5; colour table; component
   builder; the text range rule; `sign-change-event`. Bot: `expect_text <cmp> <n> "<plain text,
   | between lines>"`, `expect_text_color <#RRGGBB>`, `expect_display_rotation <qx> <qy> <qz>
   <qw> [tol]`, and `edit_sign <x> <y> <z> <l1>|<l2>|<l3>|<l4>` (sends the sign update packet).
   Scenario `preview_signs.scn` + `.bot2`: standing, wall and hanging signs with text on both
   sides, one dyed red, one glowing; assert text, colour, light, translation, rotation and scale
   against 3.6.2 in both previews; bot A edits a sign and bot B sees the new text within 1 s; bot
   B beyond `text-range` has none; `# config: preview.content.signs=false` has none.
8. **Item contents** `[R2]`. `item_ids.rs` and its generator, the table test in the bot crate,
   the item-display wire kind, the component encoders (profile, direct banner patterns, pot
   decorations after reading `ItemStackTemplate.STREAM_CODEC` and
   `DecoratedPotRenderer.createModelTransformation`), transforms with unit tests from 3.6.2
   (head: 16 rotations and 4 walls; banner standing and wall; campfire 4 slots x 4 facings).
   Bot: `expect_item_display <item> <cmp> <n>`, `expect_item_component <item> <component>
   <text>` with its own decoder for `profile` (name), `banner_patterns` (pattern ids and dyes)
   and `pot_decorations`. Scenario `preview_items.scn`: a head with a profile, a standing and a
   wall banner with two layers, a pot with sherds, a campfire with two items, a lectern with a
   book (placed by `setblock` with NBT from the console); assert the item, the component, that no
   block display exists at the replaced positions, and the transform; then every kind switched
   off by its key.
9. **Content caps and priority** `[R2]`. `max-entities`, order, `max-text-bytes`; unit tests;
   scenario with 20 signs and `# config: preview.content.max-entities=5`: exactly 5 text displays,
   the nearest ones, and the block count unchanged.
10. **Docs.** README (config table, a section "What the previews can and cannot show" with the
   stated limits of fluids and contents, and the privacy rules of 3.7), CHANGELOG under 1.4.0,
   `docs/BOT_TESTING.md` (new assertions and scenarios), `docs/TESTING.md` (section 7), PARITY:
   pair rule (Java drew cut halves), fluid quads and undrawn empty blocks (Java spawned displays
   that showed nothing), contents (Java drew none), interaction probe in place of Java's block
   event routing (spec04 section 8.1-8.3), each with its reason; `docs/port/UPSTREAM.md`: no item id
   lookup, no entity NBT or hanging-entity getters, the banner pattern encoder, all in generic
   words. Copy the appendix script and `gen_item_ids.py` to `tools/preview-audit/` and name both
   in the upgrade notes.

Verification for every phase: `scripts/dev.sh test`, release build with zero warnings,
`SMOKE_COMMANDS=$'jar selftest' scripts/dev.sh smoke 25`, `scripts/bot-test.sh` (all scenarios).

## 7. Real-client checklist (`docs/TESTING.md`, "1.4.0 - block states in the previews")

A bot proves the bytes; these need eyes, on the owner's modded 26.4 client (Sodium, Iris,
EntityCulling, MoreCulling) and once on a vanilla one. Build inside a jar at the default scale,
look from outside, then build the same next to the jar and look from inside.

1. Double chest in each of the 4 facings, a trapped one, a copper one: one chest, latch in the
   middle, no seam (a seam is plan 17's gap item), no open side.
2. Place the second chest while a second player watches the miniature: it joins within a second.
   Break one half: the other becomes a single chest.
3. Door (both halves, open and closed after a click), bed, sunflower, extended piston.
4. Fence corner, wall with a post, pane cross, corner stairs, powered wire, vines on two faces.
5. `preview.exterior.max-blocks` set low: no half chest at the cut.
6. Inside a jar next to a house: a double chest half hidden behind a wall is drawn whole.
7. `[R2]` **Fluids, the deciding item.** A pond, an aquarium with glass walls, a waterfall, a
   lava pool, a waterlogged stair: the quads are visible from every side and from above (if a
   face is missing, the front side is the other one: one constant), the water reads as water,
   nothing flickers against the glass of the aquarium, against stained glass behind the water, or
   against the jar itself, with and without a shader pack. If it flickers or vanishes on the
   modded client: set `preview.fluids.mode = "blocks"` as the default and say so in the report.
8. `[R2]` Signs: text sits on the board, centred, in both previews, on standing, wall and
   hanging signs, front and back; a dyed and a glowing sign have the right colour (no outline:
   stated limit); the text of a sign in a dark room is dark.
9. `[R2]` A head with a skin (first sight can show the default skin until the client has loaded
   the texture), a standing and a wall banner with patterns (pole stub under the wall banner,
   Q5), a pot with sherds: each exactly where the plain block was.
10. `[R2]` Campfire with four items: lying on the logs in the four corners. Lectern book: lies on
    the slope and reads as a book (Q4); otherwise turn the kind off by default.

## 8. Report

Per phase: what changed, commit id, test numbers; every row of sections 2 and 5 with its outcome;
the result of `materialize_states`; anything not done and why.

## 9. Not verified, and how to verify `[R2: new]`

| Claim | How to verify |
|---|---|
| A text display's background is visible from local +z (derived from `TextDisplayRenderer.submitInner`; the pipeline culls back faces) | checklist 7; a wrong sign is one constant |
| Order of text-display quads against translucent block displays and translucent terrain (only the text side of the sort was read) | checklist 7; read `TranslucentFeatureRenderPhase` for block-model submits in phase 4 |
| Side-face shade factors 0.8 and 0.6 | phase 1: read the client's face shading (search `getShade`) |
| Wire encoding of metadata types 40 (quaternion) and 5 (text component as network NBT) | phase 1: `pumpkin-protocol` metadata serializers; proven by the bot's decoder in phases 4 and 7 |
| A direct-holder banner pattern is accepted by the client | codec read (`ByteBufCodecs.holder`); phase 8 bot proves the bytes, checklist 9 the look |
| `ItemStackTemplate` bytes and the pot's model transformation | phase 8, first step |
| The `profile` component uses the same bytes as metadata type 41 | same class `ResolvableProfile.STREAM_CODEC` on the client; checklist 9 |
| Shader packs and culling mods draw text and item displays like vanilla | checklist, on the owner's instance |
| Armour-stand limb poses in mirrors | read `transfer/mobs.rs` `capture` / `apply`; out of this plan |
| Materialization keeps neighbour-dependent states | selftest `materialize_states`, phase 1 |
| Whether Pumpkin 0.3.0 stores `filtered_messages` in practice (no filter service was found) | grep `filtered_messages` writers in `PC/`; the rule is harmless when the field is absent |

## Appendix: finding blocks a display cannot draw (run when the Minecraft version changes)

Unpack `assets/minecraft/blockstates` and `assets/minecraft/models/block` from the client jar into
a scratch folder and run:

```python
import json, os, sys
root = sys.argv[1]
bs, md = os.path.join(root, 'assets/minecraft/blockstates'), os.path.join(root, 'assets/minecraft/models')
cache = {}
def has_elements(name):
    name = name.split(':')[-1]
    if name not in cache:
        p = os.path.join(md, name + '.json')
        j = json.load(open(p)) if os.path.exists(p) else {}
        cache[name] = len(j['elements']) > 0 if 'elements' in j else ('parent' in j and has_elements(j['parent']))
    return cache[name]
def models(node, out):
    if isinstance(node, dict):
        if isinstance(node.get('model'), str): out.append(node['model'])
        for v in node.values(): models(v, out)
    elif isinstance(node, list):
        for v in node: models(v, out)
for f in sorted(os.listdir(bs)):
    ms = []; models(json.load(open(os.path.join(bs, f))), ms)
    if not any(has_elements(m) for m in set(ms)): print(f[:-5])
```

Remove from the output every block that `BuiltInBlockModels.addDefaults` of that client gives a
special model (chests, heads, banners, shulker boxes, pots, conduit, statues, end portal and
gateway in 26.4). What is left, apart from the air blocks, must be `barrier`, `structure_void`,
`INVISIBLE_BLOCKS` and the fluids.
