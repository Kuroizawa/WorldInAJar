//! Plugin TOML configuration model, parser with per-key fallback warnings, and derived helpers.
//!
//! Java: `config.yml` keys read across `JarItems`, `InteriorService`, `JarListener`,
//! `JarBackService`, `PreviewService`, and `DistantHorizonsIntegration`.

use crate::error::CoreError;
use toml::{Table, Value};

/// Full commented default `config.toml` shipped by the plugin.
///
/// Parsing this constant via [`Config::from_toml`] equals [`Config::default`] with zero warnings.
pub const DEFAULT_CONFIG_TOML: &str = r#"# Entity preview backend: "manequeen" (built-in, alias "mannequin") or "protocol" (accepted with
# a warning on Pumpkin; uses the built-in backend).
entity-preview = "manequeen"

# Optional integrations. Both are soft: with the other plugin missing, too old (a release without
# the API the forks add) or disabled here, World in a Jar behaves exactly as without them.
#
# PumpkinVoice (Simple Voice Chat server): voice crosses the glass of a jar. People inside are heard
# by whoever carries the jar (or stands near a placed one), quiet and muffled, and the carrier is
# heard inside from the ceiling. Nothing is routed per audio frame: only the topology is sent.
[voice]
enabled = true
# Loudness of the people inside for the holder, per wall (0.05-1). Walls compound: 0.4, 0.16, ...
out-gain = 0.4
# Loudness of the holder for the people inside (0.1-1).
in-gain = 1.0
# Extra loudness of the holder inside (1-2); needs PumpkinVoice with effects.
in-boost = 1.3
# Muffle ("as if under water") what passes through a wall; needs PumpkinVoice with effects.
muffle = true
# Players within this many blocks of a carrier (not the carrier) also hear a carried jar and are
# heard inside. 0 = off (the jar is private to its carrier), at most 16.
carried-bystander-radius = 0.0
# Range around a placed jar in which players hear and are heard through the glass. 0 = the voice
# plugin's own voice distance.
placed-range = 0.0
# Relay whispers through the glass too.
relay-whisper = false
# Deepest nesting of jars (carried or placed in each other) the voice follows (1-8).
max-depth = 8

# Distant Horizons: asks the DistantHorizonsSupportPumpkin plugin (a release with the world policy
# API) to cap the level of the interior world, so the LODs of other jars' interiors are never served.
[distant-horizons]
enabled = true
# Render distance in chunks for the interior world; 0 = no LODs there.
interior-render-distance = 0

# Interior edge length in blocks (8..256). Existing jars retain the scale they were created with.
# The default 8 gives an 8 x 8 x 8 room behind each glass block (the barrier shell lies just
# outside the room, it takes none of it); the Paper plugin used 32.
# Note: previewed players/entities are resized with Minecraft's scale attribute, which the
# game clamps to 1/16..16 on every client. With scale above 16, blocks still scale fully
# but previewed entities cap at 16x (and miniatures at 1/16th).
[jar]
scale = 8
# Maximum exterior width, height, or depth, in glass blocks, for attached jar assemblies.
# Horizontal size is also constrained by interior.allocation-stride; height is constrained
# by the interior world's build limit.
max-combined-size = 9
# Minutes a player must continuously keep a jar item in their inventory before they become
# its "last holder", allowing them to recall it later with /jar back.
last-holder-minutes = 5
# A jar remembers which of its sides faced the player who broke it and is turned (in quarter
# turns) when placed again so that this side faces the placing player; its inside never changes.
# false: a jar keeps the orientation it has (new jars still get their portal on the side facing
# you). Applies at once (no /jar reload needed for jars placed afterwards).
rotate-on-place = true

# Isolation of jar interiors from the real world. Changes apply on /jar reload.
[isolation]
# Block external teleports (commands, other plugins, ender pearls, spectating) from crossing
# between jar interiors and the outside world. Outside->inside teleports are redirected to the
# jar's real-world location instead; inside->outside teleports are cancelled. Plugin-driven
# movement (portals, spectating via jar items, /jar admin commands) is never affected.
teleports = true
# Deaths inside a jar respawn inside that jar, and right-clicking a bed inside a jar saves a
# per-jar respawn point instead of setting a vanilla spawn. When disabled, vanilla respawn
# rules apply everywhere.
respawns = true
# Teleport allowed worlds: worlds a plugin may move a player inside a jar to for a moment (some
# plugins park a player in a world of their own for a tick, e.g. to refresh the skin). Such a
# hop is not refused; the player stays an occupant of the jar (nothing of leaving a jar happens),
# may only come back into the same jar, and is brought back after 10 seconds. A name that does
# not exist does nothing. The interior world, and the world the player's jar stands in, never
# count.
teleport-allowed-worlds = ["pumpkinskins_limbo"]

# Entities walking or flying through a jar's portal.
[transfer]
# Players enter and leave a jar by walking into its portal (touch). Off by default: a jar is
# entered and left with a right-click on the portal, and nobody is moved by accident. Inside a
# carried jar, walking into the portal starts watching the outside through the carrier (as the
# right-click does); nobody is thrown out of a carried jar.
players = false
# Re-create non-player mobs on the other side of a portal. The host cannot move a mob between
# worlds, so the mob is copied (name, health, equipment, age, colour, owner, ...) and the
# original removed. Lost on the way: villager trades, wolf/cat variants, potion effects, UUID.
mobs = true
# Mobs that never go through a portal because their important state cannot be copied.
mob-blacklist = ["minecraft:villager", "minecraft:wandering_trader", "minecraft:ender_dragon", "minecraft:wither"]

[interior]
world = "world_in_a_jar"
base-y = 64
# Distance in blocks between the allocation squares of two jar cells. A player inside one jar
# loads (and generates, as void) every chunk within the server view distance; the gap keeps that
# area from reaching a cell that is assigned to a jar later (view distance 32 needs 32*16+16 =
# 528). Existing servers keep the layout stored in jars.json; changing this key afterwards is
# refused while jars exist.
cell-gap = 528
# Fixed allocation spacing prevents cells created under different scale settings overlapping.
# Keep this at least jar.scale * jar.max-combined-size.
allocation-stride = 320
mob-spawning = true
# Accepted for compatibility with the Java config and ignored on Pumpkin: a combination copies
# snapshots and writes them when the new cell's chunks are generated, sliced by the shared tick
# budget (performance.max-millis-per-tick).
combination-blocks-per-tick = 2048
combination-max-millis-per-tick = 2.0

[interior.environment]
# A player inside a jar sees the time of day of the world the jar stands in (per player; the
# interior world itself keeps its own clock). Restored on every way out.
sync-time = true
# ... and its weather (rain, thunderstorm), per player. The interior world itself is kept clear.
sync-weather = true

[preview]
# Viewer visibility and full entity-state reconciliation run on this interval.
# Movement of previewed entities and player markers is synced every server tick.
update-ticks = 5
# Minimum ticks between two resamples of one jar's miniature. 1 refreshes on the next server
# tick; changes in between are coalesced into one resample and applied as a diff (only the
# changed blocks are sent).
block-update-ticks = 1
# Accepted for compatibility with the Java config and ignored on Pumpkin: the miniature is built
# from the jar's snapshot and the live interior scanner is the only source of changes, so no
# periodic full rescan is needed.
block-refresh-ticks = 100

# Light of the previews (the miniature in a jar and the outside world seen from inside). Every
# preview block carries its own light level, so a preview is never black because of what stands at
# one spot.
[preview.lighting]
# real: each block gets the light of the block it shows (the miniature: computed from the jar's
# contents, a torch inside glows; the outside view: the light of the outside world). The sky part
# still follows the time of day and the weather on the client.
# fixed: one level for every preview block (fixed-block-light / fixed-sky-light).
# client: no override, the client lights a whole preview from the light at one point (the
# behaviour before 1.4.0; a block placed on that point turns the preview black).
mode = "real"
# Lowest block light of a preview block in real mode (0-15): dark rooms, caves, the Nether and the
# End stay readable.
min-block-light = 4
# Levels used by mode = "fixed" (0-15).
fixed-block-light = 15
fixed-sky-light = 15

# How block states are drawn in both previews (plan 18).
[preview.blocks]
# Never draw half of a pair (double chest, door, bed, tall plant, extended piston): when the
# other half is cut by a block cap, the edge of the sampled area or (inside a jar) occlusion
# culling, a hidden half is drawn after all or the cut one is drawn as a single block.
keep-pairs = true

# Water and lava (plan 18). The client draws a fluid only from its chunks, so the previews imitate
# it: "quads" = flat translucent rectangles in the fluid's colour at the right height (no texture,
# no animation, not seen from below); "blocks" = a stand-in block per surface block, squashed to
# the fluid's height; "off" = fluids are not drawn.
[preview.fluids]
mode = "quads"
# AARRGGBB colours of the quads (the mean colour of the vanilla still texture, water with the
# default tint). Side faces are darkened like the client darkens block sides.
water-color = "B42C529E"
lava-color = "FFD45A12"
# Stand-in blocks of mode "blocks"; "" hides that fluid.
water-block = "minecraft:blue_stained_glass"
lava-block = "minecraft:magma_block"

# Contents of block entities (plan 18): sign text, banner patterns, head skins, pot sherds,
# campfire items and the lectern's book, as extra displays (signs, campfires, lecterns) or in place
# of the block's display (banners, heads, pots). Only contents of blocks a preview draws are sent.
[preview.content]
signs = true
banners = true
heads = true
pots = true
campfires = true
lecterns = true
# Extra displays per scene (text displays, campfire and lectern items), nearest first. Blocks are
# never dropped for contents.
max-entities = 128
# Miniature only: sign text is sent to players within this many blocks of the jar; 0 = never.
text-range = 8
# A sign side whose text component is larger is sent as plain text, 4 lines of 64 characters.
max-text-bytes = 1024

[preview.exterior]
enabled = true
# Only players in the jar's outside world and within this distance receive virtual entity packets.
viewer-distance = 6.0
# Hard caps for virtual interior block displays and occupant mannequins per jar.
max-blocks = 2048
max-player-markers = 16
# Used by entity-preview: protocol. Includes players, mobs, items and projectiles.
max-entities = 64

[preview.interior]
enabled = true
# 3D radius of outside blocks around, above, and below the jar rendered for occupants.
outside-radius = 12
# Exact outside-world blocks visible to occupants. Keep this above the exposed block count
# for the configured radius; blocks are never stretched or substituted to meet this limit.
max-blocks = 4096
max-player-markers = 16
# Used by entity-preview: protocol. Includes players, mobs, items and projectiles.
max-entities = 64
# Represent nearby outside players with viewer-specific virtual mannequins.
show-players = true

# Hide outside blocks that cannot be seen from anywhere inside the jar. Minecraft does no
# client-side occlusion culling for block displays, so every hidden block otherwise costs the
# client a jar-sized cube to draw every frame. Visibility is traced incrementally and
# cached, so it is only recomputed when the blocks around the jar change.
[preview.interior.occlusion]
enabled = true
# Spacing, in interior blocks, between the eye points visibility is traced from. Smaller
# keeps more blocks (safer, slower); the whole interior volume is covered either way.
eye-spacing = 15
# Upper bound on eye points. The spacing widens automatically to stay under it.
max-eye-points = 128

# Pumpkin-specific player marker options.
[preview.markers]
# Accepted for compatibility and ignored: player markers are real scaled mannequins showing the
# player's skin, no extra head display is drawn.
heads = true
# Show the player's name over the mirror of a player (never over an invisible player) and a
# named mob's name over its mirror. Off: no text at all over player and mob mirrors.
names = false
# Send each viewer the real skin of a marked player (a per-viewer entity-metadata packet with the
# player's profile for the mannequin). Turn it off to show the default skin if a client ever
# rejects the packet.
skins = true

# Pumpkin WASM tick-budget controls (port-only).
[performance]
# Total wall-clock budget in milliseconds per server tick for all plugin background work.
max-millis-per-tick = 2.0
# Maximum preview entity packets sent per server tick across all viewers.
packets-per-tick = 512
# Maximum interior block reads per server tick when refreshing jar snapshots.
snapshot-reads-per-tick = 16384
# Maximum memory in MiB for the in-memory jar snapshot cache (LRU evicted).
snapshot-cache-mb = 64
# Maximum memory in MiB for the in-memory cache of the outside world around placed jars (the
# persisted copy that lets the interior view draw the outside while its chunks are unloaded).
outside-cache-mb = 32
# Accepted and ignored: viewers are matched on every preview.update-ticks pass.
viewer-scan-ticks = 5
"#;

/// Entity preview backend selection.
///
/// Java: `PreviewService.configureEntityBackend` (`entity-preview`).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Default)]
pub enum EntityPreviewMode {
    /// Built-in client-side marker backend (`"manequeen"` / `"mannequin"`).
    #[default]
    Manequeen,
}

/// Top-level plugin configuration.
///
/// Java: `config.yml`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Config {
    /// Entity preview backend (`entity-preview`).
    pub entity_preview: EntityPreviewMode,
    /// `[jar]` section.
    pub jar: JarConfig,
    /// `[isolation]` section.
    pub isolation: IsolationConfig,
    /// `[transfer]` section (port-only: Pumpkin cannot move mobs between worlds).
    pub transfer: TransferConfig,
    /// `[interior]` section.
    pub interior: InteriorConfig,
    /// `[preview]` section.
    pub preview: PreviewConfig,
    /// `[performance]` section (port-only).
    pub performance: PerformanceConfig,
    /// `[voice]` section (PumpkinVoice integration, plan 14).
    pub voice: VoiceSettings,
    /// `[distant-horizons]` section (Distant Horizons support integration, plan 14).
    pub distant_horizons: DistantHorizonsConfig,
}

/// `[voice]` configuration section (plan 14 A3).
#[derive(Clone, Debug, PartialEq)]
pub struct VoiceSettings {
    /// `voice.enabled`, default `true`.
    pub enabled: bool,
    /// `voice.out-gain`, default `0.4`, clamped `0.05..=1`.
    pub out_gain: f64,
    /// `voice.in-gain`, default `1.0`, clamped `0.1..=1`.
    pub in_gain: f64,
    /// `voice.in-boost`, default `1.3`, clamped `1..=2`.
    pub in_boost: f64,
    /// `voice.muffle`, default `true`.
    pub muffle: bool,
    /// `voice.carried-bystander-radius`, default `0` (off), clamped `0..=16`.
    pub carried_bystander_radius: f64,
    /// `voice.placed-range`, default `0` (the voice plugin's distance), clamped `0..=1024`.
    pub placed_range: f64,
    /// `voice.relay-whisper`, default `false`.
    pub relay_whisper: bool,
    /// `voice.max-depth`, default `8`, clamped `1..=8`.
    pub max_depth: i32,
}

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            out_gain: 0.4,
            in_gain: 1.0,
            in_boost: 1.3,
            muffle: true,
            carried_bystander_radius: 0.0,
            placed_range: 0.0,
            relay_whisper: false,
            max_depth: 8,
        }
    }
}

/// `[distant-horizons]` configuration section (plan 14 A3).
#[derive(Clone, Debug, PartialEq)]
pub struct DistantHorizonsConfig {
    /// `distant-horizons.enabled`, default `true`.
    pub enabled: bool,
    /// `distant-horizons.interior-render-distance` in chunks, default `0`, clamped `0..=4096`.
    pub interior_render_distance: i32,
}

impl Default for DistantHorizonsConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            interior_render_distance: 0,
        }
    }
}

/// `[jar]` configuration section.
///
/// Java: `config.yml` `jar.*`.
#[derive(Clone, Debug, PartialEq)]
pub struct JarConfig {
    /// Interior edge length in blocks (`jar.scale`, default `8`, clamped `8..=256`).
    pub scale: i32,
    /// Maximum exterior dimension in glass blocks (`jar.max-combined-size`, default `9`, `>= 1`).
    pub max_combined_size: i32,
    /// Continuous hold minutes for `/jar back` (`jar.last-holder-minutes`, default `5`).
    ///
    /// Java: an integer clamped to `>= 1`. Port: fractional minutes are accepted (the bot tests
    /// use `0.05` = 3 s); a non-positive value is `1` like Java's clamp, a positive one is at
    /// least [`MIN_LAST_HOLDER_MINUTES`]. Read live at every scan, so `/jar reload` applies it.
    pub last_holder_minutes: f64,
    /// Plan 19: turn a placed jar so that the side it was broken from faces the placer
    /// (`jar.rotate-on-place`, default `true`). Port-only.
    pub rotate_on_place: bool,
}

impl Default for JarConfig {
    fn default() -> Self {
        Self {
            scale: 8,
            max_combined_size: 9,
            last_holder_minutes: 5.0,
            rotate_on_place: true,
        }
    }
}

/// `[isolation]` configuration section.
///
/// Java: `config.yml` `isolation.*`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IsolationConfig {
    /// Block external teleports crossing jar boundaries (`isolation.teleports`, default `true`).
    pub teleports: bool,
    /// Keep respawns and bed spawns inside jars (`isolation.respawns`, default `true`).
    pub respawns: bool,
    /// Teleport allowed worlds (`isolation.teleport-allowed-worlds`, default
    /// `["pumpkinskins_limbo"]`): a hop of an occupant there is a trip, not an exit (plan 17).
    pub teleport_allowed_worlds: Vec<String>,
}

/// Default of `isolation.teleport-allowed-worlds`.
pub const DEFAULT_TELEPORT_ALLOWED_WORLDS: &[&str] = &["pumpkinskins_limbo"];

impl Default for IsolationConfig {
    fn default() -> Self {
        Self {
            teleports: true,
            respawns: true,
            teleport_allowed_worlds: DEFAULT_TELEPORT_ALLOWED_WORLDS.iter().map(|s| (*s).to_owned()).collect(),
        }
    }
}

/// `[transfer]` configuration section (Plan 08 B2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferConfig {
    /// Players go through a portal by walking into it (`transfer.players`, default `false`).
    pub players: bool,
    /// Re-create non-player mobs through portals (`transfer.mobs`, default `true`).
    pub mobs: bool,
    /// Entity types that never transfer (`transfer.mob-blacklist`).
    pub mob_blacklist: Vec<String>,
}

impl Default for TransferConfig {
    fn default() -> Self {
        Self {
            players: false,
            mobs: true,
            mob_blacklist: vec![
                "minecraft:villager".to_owned(),
                "minecraft:wandering_trader".to_owned(),
                "minecraft:ender_dragon".to_owned(),
                "minecraft:wither".to_owned(),
            ],
        }
    }
}

/// `[interior]` configuration section.
///
/// Java: `config.yml` `interior.*`.
#[derive(Clone, Debug, PartialEq)]
pub struct InteriorConfig {
    /// Shared interior void world name (`interior.world`, default `"world_in_a_jar"`).
    pub world: String,
    /// Base Y level of every interior cell (`interior.base-y`, default `64`).
    pub base_y: i32,
    /// Gap in blocks between adjacent interior cells (`interior.cell-gap`, default `528` =
    /// `32 * 16 + 16`, so a view distance of 32 cannot reach a neighbouring cell).
    pub cell_gap: i32,
    /// Fixed allocation stride per cell (`interior.allocation-stride`, default `320`).
    pub allocation_stride: i32,
    /// Allow mob spawning in the interior world (`interior.mob-spawning`, default `true`).
    pub mob_spawning: bool,
    /// Block edit cap per tick (`interior.combination-blocks-per-tick`, default `2048`, `>= 128`).
    pub combination_blocks_per_tick: i32,
    /// Wall-clock cap per tick (`interior.combination-max-millis-per-tick`, default `2.0`, `>= 0.25`).
    pub combination_max_millis_per_tick: f64,
    /// `[interior.environment]` (plan 17).
    pub environment: EnvironmentConfig,
}

/// `[interior.environment]`: what occupants see of the world their jar stands in.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct EnvironmentConfig {
    /// `sync-time` (default `true`): the outside time of day, per player.
    pub sync_time: bool,
    /// `sync-weather` (default `true`): the outside rain and thunder, per player.
    pub sync_weather: bool,
}

impl Default for EnvironmentConfig {
    fn default() -> Self {
        Self {
            sync_time: true,
            sync_weather: true,
        }
    }
}

impl Default for InteriorConfig {
    fn default() -> Self {
        Self {
            world: "world_in_a_jar".to_owned(),
            base_y: 64,
            cell_gap: 528,
            allocation_stride: 320,
            mob_spawning: true,
            combination_blocks_per_tick: 2048,
            combination_max_millis_per_tick: 2.0,
            environment: EnvironmentConfig::default(),
        }
    }
}

/// `[preview]` configuration section.
///
/// Java: `config.yml` `preview.*`.
#[derive(Clone, Debug, PartialEq)]
pub struct PreviewConfig {
    /// Viewer visibility & reconciliation period in ticks (`preview.update-ticks`, default `5`, `>= 1`).
    pub update_ticks: i32,
    /// Coalesced block preview update delay in ticks (`preview.block-update-ticks`, default `1`, `>= 1`).
    pub block_update_ticks: i32,
    /// Full periodic reconciliation period in ticks (`preview.block-refresh-ticks`, default `100`, `>= 1`).
    pub block_refresh_ticks: i32,
    /// `[preview.exterior]` subsection.
    pub exterior: ExteriorPreviewConfig,
    /// `[preview.interior]` subsection.
    pub interior: InteriorPreviewConfig,
    /// `[preview.markers]` subsection (port-only).
    pub markers: MarkerPreviewConfig,
    /// `[preview.lighting]` subsection (Plan 17, port-only).
    pub lighting: LightingConfig,
    /// `[preview.blocks]` subsection (Plan 18, port-only).
    pub blocks: BlocksConfig,
    /// `[preview.fluids]` subsection (Plan 18, port-only).
    pub fluids: FluidsConfig,
    /// `[preview.content]` subsection (Plan 18, port-only).
    pub content: ContentConfig,
}

/// `[preview.content]` configuration section (Plan 18 §3.6.3, port-only).
#[derive(Clone, Debug, PartialEq)]
pub struct ContentConfig {
    /// `signs`: sign and hanging-sign text.
    pub signs: bool,
    /// `banners`: banner patterns.
    pub banners: bool,
    /// `heads`: head skins.
    pub heads: bool,
    /// `pots`: pot sherds.
    pub pots: bool,
    /// `campfires`: campfire items.
    pub campfires: bool,
    /// `lecterns`: the lectern's book.
    pub lecterns: bool,
    /// `max-entities`: extra displays per scene, default 128.
    pub max_entities: i32,
    /// `text-range`: miniature sign text only for viewers this close to the jar, default 8;
    /// `0` = never.
    pub text_range: f64,
    /// `max-text-bytes`: larger sign components become cut plain text, default 1024.
    pub max_text_bytes: i32,
}

impl Default for ContentConfig {
    fn default() -> Self {
        Self {
            signs: true,
            banners: true,
            heads: true,
            pots: true,
            campfires: true,
            lecterns: true,
            max_entities: 128,
            text_range: 8.0,
            max_text_bytes: 1024,
        }
    }
}

impl ContentConfig {
    /// The switches the pure content code takes.
    #[must_use]
    pub fn switches(&self) -> crate::preview::content_display::ContentSwitches {
        crate::preview::content_display::ContentSwitches {
            signs: self.signs,
            banners: self.banners,
            heads: self.heads,
            pots: self.pots,
            campfires: self.campfires,
            lecterns: self.lecterns,
            max_text_bytes: usize::try_from(self.max_text_bytes.max(0)).unwrap_or(0),
            max_entities: usize::try_from(self.max_entities.max(0)).unwrap_or(0),
        }
    }
}

/// How the previews draw water and lava (`preview.fluids.mode`, plan 18 §3.3).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum FluidMode {
    /// Merged translucent quads (text-display backgrounds).
    Quads,
    /// A stand-in block per surface fluid block, y-scaled to the fluid height.
    Blocks,
    /// Not drawn.
    Off,
}

/// `[preview.fluids]` configuration section (Plan 18, port-only).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FluidsConfig {
    /// `mode`, default [`FluidMode::Quads`].
    pub mode: FluidMode,
    /// `water-color`, ARGB, default `0xB42C529E`.
    pub water_color: u32,
    /// `lava-color`, ARGB, default `0xFFD45A12`.
    pub lava_color: u32,
    /// `water-block` (mode `blocks`), `""` hides water.
    pub water_block: String,
    /// `lava-block` (mode `blocks`), `""` hides lava.
    pub lava_block: String,
}

impl Default for FluidsConfig {
    fn default() -> Self {
        Self {
            mode: FluidMode::Quads,
            water_color: 0xB42C_529E,
            lava_color: 0xFFD4_5A12,
            water_block: "minecraft:blue_stained_glass".to_owned(),
            lava_block: "minecraft:magma_block".to_owned(),
        }
    }
}

/// `[preview.blocks]` configuration section (Plan 18, port-only).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlocksConfig {
    /// `keep-pairs`, default `true`: a pair (double chest, door, bed, ...) is never drawn as a
    /// lone half.
    pub keep_pairs: bool,
}

impl Default for BlocksConfig {
    fn default() -> Self {
        Self { keep_pairs: true }
    }
}

/// `preview.lighting.mode` (Plan 17).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub enum LightingMode {
    /// Light per block from the real world / the jar's contents.
    #[default]
    Real,
    /// One fixed level for every preview block.
    Fixed,
    /// No brightness override (the behaviour before 1.4.0).
    Client,
}

/// `[preview.lighting]` configuration section (Plan 17, port-only).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LightingConfig {
    /// `mode`, default `real`.
    pub mode: LightingMode,
    /// `min-block-light`, default `4`, clamped `0..=15`.
    pub min_block_light: u8,
    /// `fixed-block-light`, default `15`, clamped `0..=15`.
    pub fixed_block_light: u8,
    /// `fixed-sky-light`, default `15`, clamped `0..=15`.
    pub fixed_sky_light: u8,
}

impl Default for LightingConfig {
    fn default() -> Self {
        Self {
            mode: LightingMode::Real,
            min_block_light: 4,
            fixed_block_light: 15,
            fixed_sky_light: 15,
        }
    }
}

impl Default for PreviewConfig {
    fn default() -> Self {
        Self {
            update_ticks: 5,
            block_update_ticks: 1,
            block_refresh_ticks: 100,
            exterior: ExteriorPreviewConfig::default(),
            interior: InteriorPreviewConfig::default(),
            markers: MarkerPreviewConfig::default(),
            lighting: LightingConfig::default(),
            blocks: BlocksConfig::default(),
            fluids: FluidsConfig::default(),
            content: ContentConfig::default(),
        }
    }
}

/// `[preview.exterior]` configuration section.
///
/// Java: `config.yml` `preview.exterior.*`.
#[derive(Clone, Debug, PartialEq)]
pub struct ExteriorPreviewConfig {
    /// Enable exterior miniature previews (`enabled`, default `true`).
    pub enabled: bool,
    /// Max distance in blocks for exterior viewers (`viewer-distance`, default `6.0`, `>= 0.5`).
    pub viewer_distance: f64,
    /// Max miniature block displays per jar (`max-blocks`, default `2048`, `0..=4096`).
    pub max_blocks: i32,
    /// Max occupant player markers per jar (`max-player-markers`, default `16`, `0..=100`).
    pub max_player_markers: i32,
    /// Max protocol entities per jar (`max-entities`, default `64`, `0..=256`).
    pub max_entities: i32,
}

impl Default for ExteriorPreviewConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            viewer_distance: 6.0,
            max_blocks: 2048,
            max_player_markers: 16,
            max_entities: 64,
        }
    }
}

/// `[preview.interior]` configuration section.
///
/// Java: `config.yml` `preview.interior.*`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InteriorPreviewConfig {
    /// Enable interior outside-world previews (`enabled`, default `true`).
    pub enabled: bool,
    /// 3D radius of outside blocks rendered (`outside-radius`, default `12`, `1..=24`).
    pub outside_radius: i32,
    /// Max outside block displays per jar (`max-blocks`, default `4096`, `0..=16384`).
    pub max_blocks: i32,
    /// Max outside player markers per jar (`max-player-markers`, default `16`, `0..=100`).
    pub max_player_markers: i32,
    /// Max protocol entities per jar (`max-entities`, default `64`, `0..=256`).
    pub max_entities: i32,
    /// Show outside players as markers (`show-players`, default `true`).
    pub show_players: bool,
    /// `[preview.interior.occlusion]` subsection.
    pub occlusion: OcclusionConfig,
}

impl Default for InteriorPreviewConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            outside_radius: 12,
            max_blocks: 4096,
            max_player_markers: 16,
            max_entities: 64,
            show_players: true,
            occlusion: OcclusionConfig::default(),
        }
    }
}

/// `[preview.interior.occlusion]` configuration section.
///
/// Java: `config.yml` `preview.interior.occlusion.*`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OcclusionConfig {
    /// Enable view-independent occlusion culling (`enabled`, default `true`).
    pub enabled: bool,
    /// Spacing in interior blocks between eye points (`eye-spacing`, default `15`, `1..=64`).
    pub eye_spacing: i32,
    /// Upper bound on eye points (`max-eye-points`, default `128`, `1..=4096`).
    pub max_eye_points: i32,
}

impl Default for OcclusionConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            eye_spacing: 15,
            max_eye_points: 128,
        }
    }
}

/// `[preview.markers]` configuration section (port-only).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkerPreviewConfig {
    /// Accepted and ignored (`heads`, default `true`): player markers are real mannequins.
    pub heads: bool,
    /// Send each viewer the marked player's skin as a per-viewer metadata packet (`skins`,
    /// default `true`, Plan 10 C3).
    pub skins: bool,
    /// Names over player mirrors and their own names over mob mirrors (`names`, default `false`,
    /// plan 17 phase 5).
    pub names: bool,
}

impl Default for MarkerPreviewConfig {
    fn default() -> Self {
        Self {
            heads: true,
            skins: true,
            names: false,
        }
    }
}

/// `[performance]` configuration section (port-only).
#[derive(Clone, Debug, PartialEq)]
pub struct PerformanceConfig {
    /// Max milliseconds per tick (`max-millis-per-tick`, default `2.0`, clamped `0.25..=20.0`).
    pub max_millis_per_tick: f64,
    /// Max preview packets per tick (`packets-per-tick`, default `512`, clamped `16..=8192`).
    pub packets_per_tick: i32,
    /// Max snapshot block reads per tick (`snapshot-reads-per-tick`, default `16384`, clamped `1024..=1048576`).
    pub snapshot_reads_per_tick: i32,
    /// Max in-memory snapshot cache budget in MiB (`snapshot-cache-mb`, default `64`, clamped `8..=1024`).
    pub snapshot_cache_mb: i32,
    /// Max in-memory budget in MiB of the persisted outside-world cache of placed jars
    /// (`outside-cache-mb`, default `32`, clamped `4..=512`).
    pub outside_cache_mb: i32,
    /// Interval in ticks between viewer scans (`viewer-scan-ticks`, default `5`, clamped `1..=40`).
    pub viewer_scan_ticks: i32,
}

impl Default for PerformanceConfig {
    fn default() -> Self {
        Self {
            max_millis_per_tick: 2.0,
            packets_per_tick: 512,
            snapshot_reads_per_tick: 16384,
            snapshot_cache_mb: 64,
            outside_cache_mb: 32,
            viewer_scan_ticks: 5,
        }
    }
}

impl Config {
    /// Parses a TOML configuration document.
    ///
    /// - TOML syntax errors return `Err(CoreError::Parse)`.
    /// - Unknown keys produce a warning and are ignored.
    /// - Wrongly-typed keys produce a warning and fall back to their default value.
    /// - Out-of-range values are silently clamped to their Java/port bounds.
    ///
    /// Java: `FileConfiguration` reads across `WorldInAJar` services.
    pub fn from_toml(input: &str) -> Result<(Self, Vec<String>), CoreError> {
        let root: Table = toml::from_str(input)
            .map_err(|e| CoreError::Parse(format!("Invalid config.toml syntax: {e}")))?;
        let mut cfg = Self::default();
        let mut warnings = Vec::new();
        let mut has_top_entity_preview = false;

        for (key, val) in &root {
            match key.as_str() {
                "entity-preview" => {
                    has_top_entity_preview = true;
                    cfg.entity_preview = parse_entity_preview(val, "entity-preview", &mut warnings);
                }
                "distant-horizons" => {
                    if let Some(tbl) = expect_table(val, "distant-horizons", &mut warnings) {
                        parse_distant_horizons(tbl, &mut cfg.distant_horizons, &mut warnings);
                    }
                }
                "voice" => {
                    if let Some(tbl) = expect_table(val, "voice", &mut warnings) {
                        parse_voice(tbl, &mut cfg.voice, &mut warnings);
                    }
                }
                "jar" => {
                    if let Some(tbl) = expect_table(val, "jar", &mut warnings) {
                        parse_jar(tbl, &mut cfg.jar, &mut warnings);
                    }
                }
                "isolation" => {
                    if let Some(tbl) = expect_table(val, "isolation", &mut warnings) {
                        parse_isolation(tbl, &mut cfg.isolation, &mut warnings);
                    }
                }
                "transfer" => {
                    if let Some(tbl) = expect_table(val, "transfer", &mut warnings) {
                        parse_transfer(tbl, &mut cfg.transfer, &mut warnings);
                    }
                }
                "interior" => {
                    if let Some(tbl) = expect_table(val, "interior", &mut warnings) {
                        parse_interior(tbl, &mut cfg.interior, &mut warnings);
                    }
                }
                "preview" => {
                    if let Some(tbl) = expect_table(val, "preview", &mut warnings) {
                        parse_preview(
                            tbl,
                            &mut cfg.preview,
                            &mut cfg.entity_preview,
                            has_top_entity_preview,
                            &mut warnings,
                        );
                    }
                }
                "performance" => {
                    if let Some(tbl) = expect_table(val, "performance", &mut warnings) {
                        parse_performance(tbl, &mut cfg.performance, &mut warnings);
                    }
                }
                other => {
                    warnings.push(format!("Unknown config key '{other}'; ignoring."));
                }
            }
        }

        // The interior world is known only once `[interior]` is parsed (plan 17).
        cfg.isolation.teleport_allowed_worlds = crate::trip::validate(
            &cfg.isolation.teleport_allowed_worlds,
            &cfg.interior.world,
            &mut warnings,
        );

        // If `preview.entity-preview` was parsed before `entity-preview` in the map iteration,
        // ensure top-level `entity-preview` takes precedence (already guaranteed because `Table`
        // iterates in BTreeMap order where `"entity-preview" < "preview"`).
        Ok((cfg, warnings))
    }

    /// Distance between adjacent interior cell origins (`allocation-stride + cell-gap`).
    ///
    /// Java: `CellLayout.cell` (`stride + gap` = `320 + 528 = 848` by default; the Java shipped value was `24`).
    #[must_use]
    pub const fn cell_pitch(&self) -> i32 {
        self.interior
            .allocation_stride
            .wrapping_add(self.interior.cell_gap)
    }

    /// Maximum combined interior size along X and Z, leaving at least two blocks of margin
    /// between adjacent cells' shells (`stride` when `cell-gap >= 2`, else `stride - (2 - gap)`).
    ///
    /// Java: `InteriorService.maximumInteriorSize`.
    #[must_use]
    pub const fn maximum_interior_size(&self) -> i32 {
        let shortfall = if self.interior.cell_gap < 2 {
            2_i32.saturating_sub(self.interior.cell_gap)
        } else {
            0
        };
        let eff = self.interior.allocation_stride.saturating_sub(shortfall);
        if eff < 1 { 1 } else { eff }
    }

    /// Maximum combined interior height given the interior world's max build height, leaving one
    /// block above the top cell for the margin ceiling shell
    /// (`max(1, world_max_height - base-y - 1)`).
    ///
    /// Java: `InteriorService.maximumInteriorHeight`.
    #[must_use]
    pub const fn maximum_interior_height(&self, world_max_height: i32) -> i32 {
        let diff = world_max_height
            .saturating_sub(self.interior.base_y)
            .saturating_sub(1);
        if diff < 1 { 1 } else { diff }
    }

    /// Configured jar scale clamped to `8..=256`.
    ///
    /// Java: `JarItems.create` / `JarItems.scale`.
    #[must_use]
    pub const fn clamped_jar_scale(&self) -> i32 {
        crate::item_codec::clamp_item_scale(self.jar.scale)
    }

    /// Configured maximum combined size clamped to `>= 1`.
    ///
    /// Java: `JarListener.attach` (`max(1, config "jar.max-combined-size")`).
    #[must_use]
    pub const fn maximum_combined_size(&self) -> i32 {
        if self.jar.max_combined_size < 1 {
            1
        } else {
            self.jar.max_combined_size
        }
    }
}

fn expect_table<'a>(val: &'a Value, path: &str, warnings: &mut Vec<String>) -> Option<&'a Table> {
    if let Some(tbl) = val.as_table() {
        Some(tbl)
    } else {
        warnings.push(format!(
            "Config section '{path}' has wrong type (expected table); using defaults."
        ));
        None
    }
}

fn parse_bool(val: &Value, path: &str, default: bool, warnings: &mut Vec<String>) -> bool {
    if let Some(b) = val.as_bool() {
        b
    } else {
        warnings.push(format!(
            "Config key '{path}' expected boolean; using default {default}."
        ));
        default
    }
}

fn parse_string(val: &Value, path: &str, default: &str, warnings: &mut Vec<String>) -> String {
    if let Some(s) = val.as_str() {
        s.to_owned()
    } else {
        warnings.push(format!(
            "Config key '{path}' expected string; using default '{default}'."
        ));
        default.to_owned()
    }
}

fn parse_i32(val: &Value, path: &str, default: i32, warnings: &mut Vec<String>) -> i32 {
    if let Some(n) = val.as_integer().and_then(|v| i32::try_from(v).ok()) {
        n
    } else {
        warnings.push(format!(
            "Config key '{path}' expected 32-bit integer; using default {default}."
        ));
        default
    }
}

fn parse_f64(val: &Value, path: &str, default: f64, warnings: &mut Vec<String>) -> f64 {
    let parsed = val
        .as_float()
        .or_else(|| val.as_integer().map(|i| i as f64));
    match parsed {
        Some(f) if f.is_finite() => f,
        _ => {
            warnings.push(format!(
                "Config key '{path}' expected finite number; using default {default}."
            ));
            default
        }
    }
}

fn parse_entity_preview(
    val: &Value,
    path: &str,
    warnings: &mut Vec<String>,
) -> EntityPreviewMode {
    let Some(raw) = val.as_str() else {
        warnings.push(format!(
            "Config key '{path}' expected string; using default 'manequeen'."
        ));
        return EntityPreviewMode::Manequeen;
    };
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("manequeen") || trimmed.eq_ignore_ascii_case("mannequin") {
        EntityPreviewMode::Manequeen
    } else if trimmed.eq_ignore_ascii_case("protocol") {
        warnings.push(
            "entity-preview 'protocol' is not available on Pumpkin; using the built-in backend."
                .to_owned(),
        );
        EntityPreviewMode::Manequeen
    } else {
        warnings.push(format!(
            "Unknown entity-preview mode '{trimmed}'; using manequeens."
        ));
        EntityPreviewMode::Manequeen
    }
}

/// Smallest accepted positive `jar.last-holder-minutes` (0.01 minutes = 12 ticks).
pub const MIN_LAST_HOLDER_MINUTES: f64 = 0.01;

/// Java's `max(1, minutes)` for non-positive input; positive fractions are kept (port-only).
#[must_use]
pub fn clamp_last_holder_minutes(raw: f64) -> f64 {
    if !raw.is_finite() || raw <= 0.0 {
        1.0
    } else {
        raw.max(MIN_LAST_HOLDER_MINUTES)
    }
}

fn parse_jar(tbl: &Table, out: &mut JarConfig, warnings: &mut Vec<String>) {
    let def = JarConfig::default();
    for (k, v) in tbl {
        match k.as_str() {
            "scale" => {
                out.scale = parse_i32(v, "jar.scale", def.scale, warnings).clamp(crate::item_codec::MIN_ITEM_SCALE, 256);
            }
            "max-combined-size" => {
                out.max_combined_size =
                    parse_i32(v, "jar.max-combined-size", def.max_combined_size, warnings).max(1);
            }
            "last-holder-minutes" => {
                let raw = parse_f64(v, "jar.last-holder-minutes", def.last_holder_minutes, warnings);
                out.last_holder_minutes = clamp_last_holder_minutes(raw);
            }
            "rotate-on-place" => {
                out.rotate_on_place = parse_bool(v, "jar.rotate-on-place", def.rotate_on_place, warnings);
            }
            other => warnings.push(format!("Unknown config key 'jar.{other}'; ignoring.")),
        }
    }
}

fn parse_isolation(tbl: &Table, out: &mut IsolationConfig, warnings: &mut Vec<String>) {
    let def = IsolationConfig::default();
    for (k, v) in tbl {
        match k.as_str() {
            "teleports" => {
                out.teleports = parse_bool(v, "isolation.teleports", def.teleports, warnings);
            }
            "respawns" => {
                out.respawns = parse_bool(v, "isolation.respawns", def.respawns, warnings);
            }
            "teleport-allowed-worlds" => match v.as_array() {
                Some(items) => {
                    let mut list = Vec::new();
                    for item in items {
                        match item.as_str() {
                            Some(s) => list.push(s.to_owned()),
                            None => warnings.push(
                                "Config key 'isolation.teleport-allowed-worlds' entries must be strings; ignoring entry."
                                    .to_owned(),
                            ),
                        }
                    }
                    out.teleport_allowed_worlds = list;
                }
                None => warnings.push(
                    "Config key 'isolation.teleport-allowed-worlds' expected an array of world names; using the default."
                        .to_owned(),
                ),
            },
            other => warnings.push(format!("Unknown config key 'isolation.{other}'; ignoring.")),
        }
    }
}

/// Minimum `interior.base-y` that leaves one block below for the margin floor shell in an
/// overworld whose minimum build height is `-64` (Plan 15 Z4).
pub const MIN_INTERIOR_BASE_Y: i32 = -63;

/// Minimum `interior.cell-gap` required so adjacent pitch squares' margin shells (`-1` and `S`)
/// never overlap and `CellLayout::cells_near` stays unambiguous (Plan 15 Z4).
pub const MIN_INTERIOR_CELL_GAP: i32 = 2;

fn parse_interior(tbl: &Table, out: &mut InteriorConfig, warnings: &mut Vec<String>) {
    let def = InteriorConfig::default();
    for (k, v) in tbl {
        match k.as_str() {
            "world" => {
                out.world = parse_string(v, "interior.world", &def.world, warnings);
            }
            "base-y" => {
                let raw = parse_i32(v, "interior.base-y", def.base_y, warnings);
                if raw < MIN_INTERIOR_BASE_Y {
                    warnings.push(format!(
                        "Config key 'interior.base-y' ({raw}) must be >= {MIN_INTERIOR_BASE_Y} to leave room for the floor shell; clamping to {MIN_INTERIOR_BASE_Y}."
                    ));
                    out.base_y = MIN_INTERIOR_BASE_Y;
                } else {
                    out.base_y = raw;
                }
            }
            "cell-gap" => {
                let raw = parse_i32(v, "interior.cell-gap", def.cell_gap, warnings);
                if raw < MIN_INTERIOR_CELL_GAP {
                    warnings.push(format!(
                        "Config key 'interior.cell-gap' ({raw}) must be >= {MIN_INTERIOR_CELL_GAP} so adjacent shells stay disjoint; clamping to {MIN_INTERIOR_CELL_GAP}."
                    ));
                    out.cell_gap = MIN_INTERIOR_CELL_GAP;
                } else {
                    out.cell_gap = raw;
                }
            }
            "allocation-stride" => {
                out.allocation_stride =
                    parse_i32(v, "interior.allocation-stride", def.allocation_stride, warnings);
            }
            "mob-spawning" => {
                out.mob_spawning =
                    parse_bool(v, "interior.mob-spawning", def.mob_spawning, warnings);
            }
            "combination-blocks-per-tick" => {
                out.combination_blocks_per_tick = parse_i32(
                    v,
                    "interior.combination-blocks-per-tick",
                    def.combination_blocks_per_tick,
                    warnings,
                )
                .max(128);
            }
            "combination-max-millis-per-tick" => {
                out.combination_max_millis_per_tick = parse_f64(
                    v,
                    "interior.combination-max-millis-per-tick",
                    def.combination_max_millis_per_tick,
                    warnings,
                )
                .max(0.25);
            }
            "environment" => {
                if let Some(sub) = expect_table(v, "interior.environment", warnings) {
                    for (k2, v2) in sub {
                        match k2.as_str() {
                            "sync-time" => {
                                out.environment.sync_time =
                                    parse_bool(v2, "interior.environment.sync-time", true, warnings);
                            }
                            "sync-weather" => {
                                out.environment.sync_weather =
                                    parse_bool(v2, "interior.environment.sync-weather", true, warnings);
                            }
                            other => warnings.push(format!(
                                "Unknown config key 'interior.environment.{other}'; ignoring."
                            )),
                        }
                    }
                }
            }
            other => warnings.push(format!("Unknown config key 'interior.{other}'; ignoring.")),
        }
    }
}

fn parse_preview(
    tbl: &Table,
    out: &mut PreviewConfig,
    entity_preview: &mut EntityPreviewMode,
    has_top_entity_preview: bool,
    warnings: &mut Vec<String>,
) {
    let def = PreviewConfig::default();
    for (k, v) in tbl {
        match k.as_str() {
            "entity-preview" => {
                if !has_top_entity_preview {
                    *entity_preview = parse_entity_preview(v, "preview.entity-preview", warnings);
                }
            }
            "update-ticks" => {
                out.update_ticks =
                    parse_i32(v, "preview.update-ticks", def.update_ticks, warnings).max(1);
            }
            "block-update-ticks" => {
                out.block_update_ticks =
                    parse_i32(v, "preview.block-update-ticks", def.block_update_ticks, warnings)
                        .max(1);
            }
            "block-refresh-ticks" => {
                out.block_refresh_ticks = parse_i32(
                    v,
                    "preview.block-refresh-ticks",
                    def.block_refresh_ticks,
                    warnings,
                )
                .max(1);
            }
            "exterior" => {
                if let Some(sub) = expect_table(v, "preview.exterior", warnings) {
                    parse_preview_exterior(sub, &mut out.exterior, warnings);
                }
            }
            "interior" => {
                if let Some(sub) = expect_table(v, "preview.interior", warnings) {
                    parse_preview_interior(sub, &mut out.interior, warnings);
                }
            }
            "markers" => {
                if let Some(sub) = expect_table(v, "preview.markers", warnings) {
                    parse_preview_markers(sub, &mut out.markers, warnings);
                }
            }
            "lighting" => {
                if let Some(sub) = expect_table(v, "preview.lighting", warnings) {
                    parse_preview_lighting(sub, &mut out.lighting, warnings);
                }
            }
            "blocks" => {
                if let Some(sub) = expect_table(v, "preview.blocks", warnings) {
                    for (k, v) in sub {
                        match k.as_str() {
                            "keep-pairs" => {
                                out.blocks.keep_pairs = parse_bool(v, "preview.blocks.keep-pairs", true, warnings);
                            }
                            other => warnings.push(format!("Unknown config key 'preview.blocks.{other}'; ignoring.")),
                        }
                    }
                }
            }
            "fluids" => {
                if let Some(sub) = expect_table(v, "preview.fluids", warnings) {
                    parse_preview_fluids(sub, &mut out.fluids, warnings);
                }
            }
            "content" => {
                if let Some(sub) = expect_table(v, "preview.content", warnings) {
                    parse_preview_content(sub, &mut out.content, warnings);
                }
            }
            other => warnings.push(format!("Unknown config key 'preview.{other}'; ignoring.")),
        }
    }
}

fn parse_preview_content(tbl: &Table, out: &mut ContentConfig, warnings: &mut Vec<String>) {
    let def = ContentConfig::default();
    for (k, v) in tbl {
        let path = format!("preview.content.{k}");
        match k.as_str() {
            "signs" => out.signs = parse_bool(v, &path, def.signs, warnings),
            "banners" => out.banners = parse_bool(v, &path, def.banners, warnings),
            "heads" => out.heads = parse_bool(v, &path, def.heads, warnings),
            "pots" => out.pots = parse_bool(v, &path, def.pots, warnings),
            "campfires" => out.campfires = parse_bool(v, &path, def.campfires, warnings),
            "lecterns" => out.lecterns = parse_bool(v, &path, def.lecterns, warnings),
            "max-entities" => {
                out.max_entities = parse_i32(v, &path, def.max_entities, warnings);
                if out.max_entities < 0 {
                    warnings.push(format!("Config key '{path}' must be >= 0; using 0."));
                    out.max_entities = 0;
                }
            }
            "text-range" => {
                out.text_range = parse_f64(v, &path, def.text_range, warnings);
                if out.text_range < 0.0 {
                    warnings.push(format!("Config key '{path}' must be >= 0; using 0."));
                    out.text_range = 0.0;
                }
            }
            "max-text-bytes" => {
                out.max_text_bytes = parse_i32(v, &path, def.max_text_bytes, warnings);
                if out.max_text_bytes < 64 {
                    warnings.push(format!("Config key '{path}' must be >= 64; using 64."));
                    out.max_text_bytes = 64;
                }
            }
            other => warnings.push(format!("Unknown config key 'preview.content.{other}'; ignoring.")),
        }
    }
}

fn parse_preview_fluids(tbl: &Table, out: &mut FluidsConfig, warnings: &mut Vec<String>) {
    let def = FluidsConfig::default();
    let colour = |v: &Value, path: &str, default: u32, warnings: &mut Vec<String>| -> u32 {
        let raw = parse_string(v, path, "", warnings);
        crate::preview::fluid_mesh::parse_argb(&raw).unwrap_or_else(|| {
            warnings.push(format!("Config key '{path}' = '{raw}' is not an AARRGGBB colour; using {default:08X}."));
            default
        })
    };
    for (k, v) in tbl {
        match k.as_str() {
            "mode" => {
                let raw = parse_string(v, "preview.fluids.mode", "quads", warnings);
                out.mode = match raw.trim().to_ascii_lowercase().as_str() {
                    "quads" => FluidMode::Quads,
                    "blocks" => FluidMode::Blocks,
                    "off" => FluidMode::Off,
                    other => {
                        warnings.push(format!(
                            "Unknown preview.fluids.mode '{other}' (quads, blocks, off); using 'quads'."
                        ));
                        def.mode
                    }
                };
            }
            "water-color" => out.water_color = colour(v, "preview.fluids.water-color", def.water_color, warnings),
            "lava-color" => out.lava_color = colour(v, "preview.fluids.lava-color", def.lava_color, warnings),
            "water-block" => out.water_block = parse_string(v, "preview.fluids.water-block", &def.water_block, warnings),
            "lava-block" => out.lava_block = parse_string(v, "preview.fluids.lava-block", &def.lava_block, warnings),
            other => warnings.push(format!("Unknown config key 'preview.fluids.{other}'; ignoring.")),
        }
    }
}

fn parse_preview_exterior(
    tbl: &Table,
    out: &mut ExteriorPreviewConfig,
    warnings: &mut Vec<String>,
) {
    let def = ExteriorPreviewConfig::default();
    for (k, v) in tbl {
        match k.as_str() {
            "enabled" => {
                out.enabled = parse_bool(v, "preview.exterior.enabled", def.enabled, warnings);
            }
            "viewer-distance" => {
                out.viewer_distance = parse_f64(
                    v,
                    "preview.exterior.viewer-distance",
                    def.viewer_distance,
                    warnings,
                )
                .max(0.5);
            }
            "max-blocks" => {
                out.max_blocks =
                    parse_i32(v, "preview.exterior.max-blocks", def.max_blocks, warnings)
                        .clamp(0, 4096);
            }
            "max-player-markers" => {
                out.max_player_markers = parse_i32(
                    v,
                    "preview.exterior.max-player-markers",
                    def.max_player_markers,
                    warnings,
                )
                .clamp(0, 100);
            }
            "max-entities" => {
                out.max_entities =
                    parse_i32(v, "preview.exterior.max-entities", def.max_entities, warnings)
                        .clamp(0, 256);
            }
            other => warnings.push(format!(
                "Unknown config key 'preview.exterior.{other}'; ignoring."
            )),
        }
    }
}

fn parse_preview_interior(
    tbl: &Table,
    out: &mut InteriorPreviewConfig,
    warnings: &mut Vec<String>,
) {
    let def = InteriorPreviewConfig::default();
    for (k, v) in tbl {
        match k.as_str() {
            "enabled" => {
                out.enabled = parse_bool(v, "preview.interior.enabled", def.enabled, warnings);
            }
            "outside-radius" => {
                out.outside_radius = parse_i32(
                    v,
                    "preview.interior.outside-radius",
                    def.outside_radius,
                    warnings,
                )
                .clamp(1, 24);
            }
            "max-blocks" => {
                out.max_blocks =
                    parse_i32(v, "preview.interior.max-blocks", def.max_blocks, warnings)
                        .clamp(0, 16384);
            }
            "max-player-markers" => {
                out.max_player_markers = parse_i32(
                    v,
                    "preview.interior.max-player-markers",
                    def.max_player_markers,
                    warnings,
                )
                .clamp(0, 100);
            }
            "max-entities" => {
                out.max_entities =
                    parse_i32(v, "preview.interior.max-entities", def.max_entities, warnings)
                        .clamp(0, 256);
            }
            "show-players" => {
                out.show_players =
                    parse_bool(v, "preview.interior.show-players", def.show_players, warnings);
            }
            "occlusion" => {
                if let Some(sub) = expect_table(v, "preview.interior.occlusion", warnings) {
                    parse_occlusion(sub, &mut out.occlusion, warnings);
                }
            }
            other => warnings.push(format!(
                "Unknown config key 'preview.interior.{other}'; ignoring."
            )),
        }
    }
}

fn parse_occlusion(tbl: &Table, out: &mut OcclusionConfig, warnings: &mut Vec<String>) {
    let def = OcclusionConfig::default();
    for (k, v) in tbl {
        match k.as_str() {
            "enabled" => {
                out.enabled =
                    parse_bool(v, "preview.interior.occlusion.enabled", def.enabled, warnings);
            }
            "eye-spacing" => {
                out.eye_spacing = parse_i32(
                    v,
                    "preview.interior.occlusion.eye-spacing",
                    def.eye_spacing,
                    warnings,
                )
                .clamp(1, 64);
            }
            "max-eye-points" => {
                out.max_eye_points = parse_i32(
                    v,
                    "preview.interior.occlusion.max-eye-points",
                    def.max_eye_points,
                    warnings,
                )
                .clamp(1, 4096);
            }
            other => warnings.push(format!(
                "Unknown config key 'preview.interior.occlusion.{other}'; ignoring."
            )),
        }
    }
}

fn parse_light_level(val: &Value, path: &str, default: u8, warnings: &mut Vec<String>) -> u8 {
    let raw = parse_i32(val, path, i32::from(default), warnings);
    u8::try_from(raw.clamp(0, 15)).unwrap_or(default)
}

fn parse_preview_lighting(tbl: &Table, out: &mut LightingConfig, warnings: &mut Vec<String>) {
    let def = LightingConfig::default();
    for (k, v) in tbl {
        match k.as_str() {
            "mode" => {
                let raw = parse_string(v, "preview.lighting.mode", "real", warnings);
                out.mode = match raw.trim().to_ascii_lowercase().as_str() {
                    "real" => LightingMode::Real,
                    "fixed" => LightingMode::Fixed,
                    "client" => LightingMode::Client,
                    other => {
                        warnings.push(format!(
                            "Unknown preview.lighting.mode '{other}' (real, fixed, client); using 'real'."
                        ));
                        def.mode
                    }
                };
            }
            "min-block-light" => {
                out.min_block_light =
                    parse_light_level(v, "preview.lighting.min-block-light", def.min_block_light, warnings);
            }
            "fixed-block-light" => {
                out.fixed_block_light =
                    parse_light_level(v, "preview.lighting.fixed-block-light", def.fixed_block_light, warnings);
            }
            "fixed-sky-light" => {
                out.fixed_sky_light =
                    parse_light_level(v, "preview.lighting.fixed-sky-light", def.fixed_sky_light, warnings);
            }
            other => warnings.push(format!(
                "Unknown config key 'preview.lighting.{other}'; ignoring."
            )),
        }
    }
}

fn parse_preview_markers(tbl: &Table, out: &mut MarkerPreviewConfig, warnings: &mut Vec<String>) {
    let def = MarkerPreviewConfig::default();
    for (k, v) in tbl {
        match k.as_str() {
            "heads" => {
                out.heads = parse_bool(v, "preview.markers.heads", def.heads, warnings);
            }
            "skins" => {
                out.skins = parse_bool(v, "preview.markers.skins", def.skins, warnings);
            }
            "names" => {
                out.names = parse_bool(v, "preview.markers.names", def.names, warnings);
            }
            other => warnings.push(format!(
                "Unknown config key 'preview.markers.{other}'; ignoring."
            )),
        }
    }
}

fn parse_transfer(tbl: &Table, out: &mut TransferConfig, warnings: &mut Vec<String>) {
    let def = TransferConfig::default();
    for (k, v) in tbl {
        match k.as_str() {
            "players" => out.players = parse_bool(v, "transfer.players", def.players, warnings),
            "mobs" => out.mobs = parse_bool(v, "transfer.mobs", def.mobs, warnings),
            "mob-blacklist" => match v.as_array() {
                Some(items) => {
                    let mut list = Vec::new();
                    for item in items {
                        match item.as_str() {
                            Some(s) if !s.trim().is_empty() => list.push(s.trim().to_owned()),
                            _ => warnings.push(
                                "Config key 'transfer.mob-blacklist' entries must be non-empty strings; ignoring entry."
                                    .to_owned(),
                            ),
                        }
                    }
                    out.mob_blacklist = list;
                }
                None => warnings.push(
                    "Config key 'transfer.mob-blacklist' expected an array of strings; using the default list."
                        .to_owned(),
                ),
            },
            other => warnings.push(format!("Unknown config key 'transfer.{other}'; ignoring.")),
        }
    }
}

fn parse_voice(tbl: &Table, out: &mut VoiceSettings, warnings: &mut Vec<String>) {
    let def = VoiceSettings::default();
    for (k, v) in tbl {
        match k.as_str() {
            "enabled" => out.enabled = parse_bool(v, "voice.enabled", def.enabled, warnings),
            "out-gain" => {
                out.out_gain = parse_f64(v, "voice.out-gain", def.out_gain, warnings).clamp(0.05, 1.0);
            }
            "in-gain" => {
                out.in_gain = parse_f64(v, "voice.in-gain", def.in_gain, warnings).clamp(0.1, 1.0);
            }
            "in-boost" => {
                out.in_boost = parse_f64(v, "voice.in-boost", def.in_boost, warnings).clamp(1.0, 2.0);
            }
            "muffle" => out.muffle = parse_bool(v, "voice.muffle", def.muffle, warnings),
            "carried-bystander-radius" => {
                out.carried_bystander_radius = parse_f64(
                    v,
                    "voice.carried-bystander-radius",
                    def.carried_bystander_radius,
                    warnings,
                )
                .clamp(0.0, 16.0);
            }
            "placed-range" => {
                out.placed_range =
                    parse_f64(v, "voice.placed-range", def.placed_range, warnings).clamp(0.0, 1024.0);
            }
            "relay-whisper" => {
                out.relay_whisper = parse_bool(v, "voice.relay-whisper", def.relay_whisper, warnings);
            }
            "max-depth" => {
                out.max_depth = parse_i32(v, "voice.max-depth", def.max_depth, warnings).clamp(1, 8);
            }
            other => warnings.push(format!("Unknown config key 'voice.{other}'; ignoring.")),
        }
    }
}

fn parse_distant_horizons(tbl: &Table, out: &mut DistantHorizonsConfig, warnings: &mut Vec<String>) {
    let def = DistantHorizonsConfig::default();
    for (k, v) in tbl {
        match k.as_str() {
            "enabled" => {
                out.enabled = parse_bool(v, "distant-horizons.enabled", def.enabled, warnings);
            }
            "interior-render-distance" => {
                out.interior_render_distance = parse_i32(
                    v,
                    "distant-horizons.interior-render-distance",
                    def.interior_render_distance,
                    warnings,
                )
                .clamp(0, 4096);
            }
            other => warnings.push(format!(
                "Unknown config key 'distant-horizons.{other}'; ignoring."
            )),
        }
    }
}

fn parse_performance(tbl: &Table, out: &mut PerformanceConfig, warnings: &mut Vec<String>) {
    let def = PerformanceConfig::default();
    for (k, v) in tbl {
        match k.as_str() {
            "max-millis-per-tick" => {
                out.max_millis_per_tick = parse_f64(
                    v,
                    "performance.max-millis-per-tick",
                    def.max_millis_per_tick,
                    warnings,
                )
                .clamp(0.25, 20.0);
            }
            "packets-per-tick" => {
                out.packets_per_tick = parse_i32(
                    v,
                    "performance.packets-per-tick",
                    def.packets_per_tick,
                    warnings,
                )
                .clamp(16, 8192);
            }
            "snapshot-reads-per-tick" => {
                out.snapshot_reads_per_tick = parse_i32(
                    v,
                    "performance.snapshot-reads-per-tick",
                    def.snapshot_reads_per_tick,
                    warnings,
                )
                .clamp(1024, 1_048_576);
            }
            "snapshot-cache-mb" => {
                out.snapshot_cache_mb = parse_i32(
                    v,
                    "performance.snapshot-cache-mb",
                    def.snapshot_cache_mb,
                    warnings,
                )
                .clamp(8, 1024);
            }
            "outside-cache-mb" => {
                out.outside_cache_mb = parse_i32(
                    v,
                    "performance.outside-cache-mb",
                    def.outside_cache_mb,
                    warnings,
                )
                .clamp(4, 512);
            }
            "viewer-scan-ticks" => {
                out.viewer_scan_ticks = parse_i32(
                    v,
                    "performance.viewer-scan-ticks",
                    def.viewer_scan_ticks,
                    warnings,
                )
                .clamp(1, 40);
            }
            other => warnings.push(format!(
                "Unknown config key 'performance.{other}'; ignoring."
            )),
        }
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn rotate_on_place_defaults_on_and_parses() {
        assert!(Config::default().jar.rotate_on_place);
        assert!(!Config::from_toml("[jar]\nrotate-on-place = false").unwrap().0.jar.rotate_on_place);
        let (cfg, warnings) = Config::from_toml("[jar]\nrotate-on-place = \"maybe\"").unwrap();
        assert!(cfg.jar.rotate_on_place);
        assert!(!warnings.is_empty());
    }

    // Plan R10: DEFAULT_CONFIG_TOML parses to Config::default() with zero warnings
    #[test]
    fn default_config_toml_round_trip_with_zero_warnings() {
        let (cfg, warnings) = Config::from_toml(DEFAULT_CONFIG_TOML).unwrap();
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        assert_eq!(cfg, Config::default());
    }

    // Spec §17 #2 / Plan R10: shipped defaults (outside-radius = 12). The Java cell-gap of 24 was
    // replaced by 528 = 32 * 16 + 16 so that a player's view (up to 32 chunks) cannot reach a
    // neighbouring cell and generate its chunks as void before a jar is assigned there (the
    // materialization fix); existing servers keep the layout stored in jars.json.
    #[test]
    fn quirk_config_shipped_defaults_cell_gap_and_outside_radius() {
        let cfg = Config::default();
        assert_eq!(cfg.interior.cell_gap, 528);
        assert_eq!(cfg.interior.cell_gap, crate::materialize::safe_gap_for_view_distance(32));
        assert_eq!(cfg.preview.interior.outside_radius, 12);
        assert_eq!(cfg.cell_pitch(), 848);
        assert_eq!(cfg.maximum_interior_size(), 320);
        assert_eq!(cfg.maximum_interior_height(320), 255);
        assert_eq!(cfg.maximum_interior_height(50), 1);
    }

    #[test]
    fn interior_layout_validates_base_y_and_cell_gap_for_margin_shell() {
        let (cfg, warnings) = Config::from_toml(
            r#"
[interior]
base-y = -64
cell-gap = 1
"#,
        )
        .unwrap();
        assert_eq!(cfg.interior.base_y, MIN_INTERIOR_BASE_Y);
        assert_eq!(cfg.interior.cell_gap, MIN_INTERIOR_CELL_GAP);
        assert_eq!(warnings.len(), 2, "{warnings:?}");

        // Boundary values (-63 and 2) pass with zero warnings.
        let (ok, warnings) = Config::from_toml(
            r#"
[interior]
base-y = -63
cell-gap = 2
"#,
        )
        .unwrap();
        assert_eq!(ok.interior.base_y, -63);
        assert_eq!(ok.interior.cell_gap, 2);
        assert!(warnings.is_empty(), "{warnings:?}");

        // If a layout struct has gap < 2 (e.g. a stored legacy layout), maximum_interior_size
        // compensates so adjacent margin shells do not overlap.
        let mut tiny = Config::default();
        tiny.interior.allocation_stride = 100;
        tiny.interior.cell_gap = 1;
        assert_eq!(tiny.maximum_interior_size(), 99);
        tiny.interior.cell_gap = 0;
        assert_eq!(tiny.maximum_interior_size(), 98);
        tiny.interior.cell_gap = 2;
        assert_eq!(tiny.maximum_interior_size(), 100);
    }

    #[test]
    fn entity_preview_modes_and_distant_horizons_warning() {
        let (c1, w1) = Config::from_toml(r#"entity-preview = "mannequin""#).unwrap();
        assert_eq!(c1.entity_preview, EntityPreviewMode::Manequeen);
        assert!(w1.is_empty());

        let (c2, w2) = Config::from_toml(r#"entity-preview = "protocol""#).unwrap();
        assert_eq!(c2.entity_preview, EntityPreviewMode::Manequeen);
        assert_eq!(
            w2,
            vec!["entity-preview 'protocol' is not available on Pumpkin; using the built-in backend."]
        );

        // The distant-horizons section is real since plan 14: no warning.
        let (c3, w3) = Config::from_toml(
            r#"
[distant-horizons]
enabled = true
interior-render-distance = 0
"#,
        )
        .unwrap();
        assert!(w3.is_empty(), "{w3:?}");
        assert!(c3.distant_horizons.enabled);

        // Fallback preview.entity-preview key
        let (_, w4) = Config::from_toml(
            r#"
[preview]
entity-preview = "protocol"
"#,
        )
        .unwrap();
        assert_eq!(
            w4,
            vec!["entity-preview 'protocol' is not available on Pumpkin; using the built-in backend."]
        );
    }

    #[test]
    fn marker_skins_default_to_on_and_can_be_switched_off() {
        assert!(Config::default().preview.markers.skins);
        let (cfg, w) = Config::from_toml("[preview.markers]\nskins = false\n").unwrap();
        assert!(w.is_empty());
        assert!(!cfg.preview.markers.skins && cfg.preview.markers.heads);
        let (cfg, _) = Config::from_toml(DEFAULT_CONFIG_TOML).unwrap();
        assert_eq!(cfg, Config::default());
    }

    #[test]
    fn unknown_keys_and_wrong_types_warn_and_fallback_without_failing() {
        let input = r#"
unknown-top = 123
[jar]
scale = "not-a-number"
bogus = true
[performance]
packets-per-tick = "lots"
[preview.markers]
heads = "yes"
"#;
        let (cfg, warnings) = Config::from_toml(input).unwrap();
        assert_eq!(cfg, Config::default());
        assert_eq!(warnings.len(), 5);

        // Syntax error still fails
        assert!(matches!(
            Config::from_toml("[jar\nscale = 32"),
            Err(CoreError::Parse(_))
        ));
    }

    #[test]
    fn transfer_section_defaults_and_overrides() {
        let cfg = Config::default();
        assert!(cfg.transfer.mobs);
        assert!(!cfg.transfer.players, "walking through a portal is opt-in");
        let (on, w) = Config::from_toml("[transfer]\nplayers = true\n").unwrap();
        assert!(on.transfer.players && w.is_empty());
        let (bad, w) = Config::from_toml("[transfer]\nplayers = 3\n").unwrap();
        assert!(!bad.transfer.players && w.len() == 1);
        assert_eq!(
            cfg.transfer.mob_blacklist,
            vec![
                "minecraft:villager",
                "minecraft:wandering_trader",
                "minecraft:ender_dragon",
                "minecraft:wither"
            ]
        );
        let (cfg, warnings) = Config::from_toml(
            r#"
[transfer]
mobs = false
mob-blacklist = ["minecraft:creeper", "  pig  "]
"#,
        )
        .unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(!cfg.transfer.mobs);
        assert_eq!(cfg.transfer.mob_blacklist, vec!["minecraft:creeper", "pig"]);
        // an empty array really empties the list
        let (cfg, _) = Config::from_toml("[transfer]\nmob-blacklist = []\n").unwrap();
        assert!(cfg.transfer.mob_blacklist.is_empty());
    }

    #[test]
    fn transfer_section_bad_values_warn_and_fall_back() {
        let (cfg, warnings) = Config::from_toml(
            r#"
[transfer]
mobs = "yes"
mob-blacklist = "villager"
extra = 1
"#,
        )
        .unwrap();
        assert_eq!(cfg.transfer, TransferConfig::default());
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        let (cfg, warnings) = Config::from_toml("[transfer]\nmob-blacklist = [\"pig\", 5, \"\"]\n").unwrap();
        assert_eq!(cfg.transfer.mob_blacklist, vec!["pig"]);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        // a non-table section is rejected like the others
        let (cfg, warnings) = Config::from_toml("transfer = 5").unwrap();
        assert_eq!(cfg.transfer, TransferConfig::default());
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn last_holder_minutes_accepts_fractions() {
        let parse = |toml: &str| Config::from_toml(toml).unwrap();
        assert_eq!(Config::default().jar.last_holder_minutes, 5.0);
        let (cfg, w) = parse("[jar]\nlast-holder-minutes = 0.05");
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(cfg.jar.last_holder_minutes, 0.05);
        let (cfg, w) = parse("[jar]\nlast-holder-minutes = 12");
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(cfg.jar.last_holder_minutes, 12.0);
        // Non-positive values are Java's floor of 1; tiny positive values are raised to the minimum.
        assert_eq!(parse("[jar]\nlast-holder-minutes = 0").0.jar.last_holder_minutes, 1.0);
        assert_eq!(parse("[jar]\nlast-holder-minutes = -0.5").0.jar.last_holder_minutes, 1.0);
        assert_eq!(
            parse("[jar]\nlast-holder-minutes = 0.0001").0.jar.last_holder_minutes,
            MIN_LAST_HOLDER_MINUTES
        );
        // A non-number falls back to the default with a warning.
        let (cfg, w) = parse("[jar]\nlast-holder-minutes = \"soon\"");
        assert_eq!(cfg.jar.last_holder_minutes, 5.0);
        assert_eq!(w.len(), 1);
    }

    #[test]
    fn clamps_are_enforced_for_all_bounded_keys() {
        let input = r#"
[jar]
scale = 999
max-combined-size = 0
last-holder-minutes = -5

[interior]
combination-blocks-per-tick = 10
combination-max-millis-per-tick = 0.01

[preview]
update-ticks = 0
block-update-ticks = -1
block-refresh-ticks = 0

[preview.exterior]
viewer-distance = 0.1
max-blocks = 99999
max-player-markers = -1
max-entities = 999

[preview.interior]
outside-radius = 99
max-blocks = 99999
max-player-markers = 500
max-entities = -5

[preview.interior.occlusion]
eye-spacing = 0
max-eye-points = 99999

[performance]
max-millis-per-tick = 100.0
packets-per-tick = 1
snapshot-reads-per-tick = 99999999
snapshot-cache-mb = 99999
outside-cache-mb = 99999
viewer-scan-ticks = 99
"#;
        let (cfg, warnings) = Config::from_toml(input).unwrap();
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
        assert_eq!(cfg.jar.scale, 256);
        assert_eq!(cfg.jar.max_combined_size, 1);
        assert_eq!(cfg.jar.last_holder_minutes, 1.0);
        assert_eq!(cfg.interior.combination_blocks_per_tick, 128);
        assert_eq!(cfg.interior.combination_max_millis_per_tick, 0.25);
        assert_eq!(cfg.preview.update_ticks, 1);
        assert_eq!(cfg.preview.block_update_ticks, 1);
        assert_eq!(cfg.preview.block_refresh_ticks, 1);
        assert_eq!(cfg.preview.exterior.viewer_distance, 0.5);
        assert_eq!(cfg.preview.exterior.max_blocks, 4096);
        assert_eq!(cfg.preview.exterior.max_player_markers, 0);
        assert_eq!(cfg.preview.exterior.max_entities, 256);
        assert_eq!(cfg.preview.interior.outside_radius, 24);
        assert_eq!(cfg.preview.interior.max_blocks, 16384);
        assert_eq!(cfg.preview.interior.max_player_markers, 100);
        assert_eq!(cfg.preview.interior.max_entities, 0);
        assert_eq!(cfg.preview.interior.occlusion.eye_spacing, 1);
        assert_eq!(cfg.preview.interior.occlusion.max_eye_points, 4096);
        assert_eq!(cfg.performance.max_millis_per_tick, 20.0);
        assert_eq!(cfg.performance.packets_per_tick, 16);
        assert_eq!(cfg.performance.snapshot_reads_per_tick, 1_048_576);
        assert_eq!(cfg.performance.snapshot_cache_mb, 1024);
        assert_eq!(cfg.performance.outside_cache_mb, 512);
        assert_eq!(cfg.performance.viewer_scan_ticks, 40);
    }

    #[test]
    fn outside_cache_mb_default_and_clamp() {
        assert_eq!(Config::default().performance.outside_cache_mb, 32);
        let (low, _) = Config::from_toml("[performance]\noutside-cache-mb = 0\n").unwrap();
        assert_eq!(low.performance.outside_cache_mb, 4);
        let (mid, w) = Config::from_toml("[performance]\noutside-cache-mb = 100\n").unwrap();
        assert_eq!(mid.performance.outside_cache_mb, 100);
        assert!(w.is_empty());
        let (bad, w) = Config::from_toml("[performance]\noutside-cache-mb = \"x\"\n").unwrap();
        assert_eq!(bad.performance.outside_cache_mb, 32);
        assert!(!w.is_empty());
    }

    /// Plan 17: `[preview.lighting]` defaults, clamps, modes, and a file without the section.
    #[test]
    fn interior_environment_defaults_and_overrides() {
        let (cfg, warnings) = Config::from_toml("").unwrap();
        assert!(warnings.is_empty());
        assert_eq!(cfg.interior.environment, EnvironmentConfig { sync_time: true, sync_weather: true });
        let (cfg, warnings) = Config::from_toml("[interior.environment]\nsync-time = false\nbogus = 1\n").unwrap();
        assert!(!cfg.interior.environment.sync_time);
        assert!(cfg.interior.environment.sync_weather);
        assert_eq!(warnings.len(), 1);
        let (cfg, warnings) = Config::from_toml(DEFAULT_CONFIG_TOML).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(cfg.interior.environment, EnvironmentConfig::default());
    }

    #[test]
    fn teleport_allowed_worlds_default_override_and_rejections() {
        let (cfg, w) = Config::from_toml("").unwrap();
        assert!(w.is_empty());
        assert_eq!(cfg.isolation.teleport_allowed_worlds, vec!["pumpkinskins_limbo".to_owned()]);
        // A file from 1.3.0 (no key) loads without a warning and gets the default.
        let (cfg, w) = Config::from_toml("[isolation]\nteleports = true\nrespawns = false\n").unwrap();
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(cfg.isolation.teleport_allowed_worlds.len(), 1);
        let (cfg, w) = Config::from_toml("[isolation]\nteleport-allowed-worlds = []\n").unwrap();
        assert!(w.is_empty());
        assert!(cfg.isolation.teleport_allowed_worlds.is_empty());
        // The interior world is refused, also under a custom interior world name.
        let (cfg, w) = Config::from_toml(
            "[interior]\nworld = \"jars\"\n[isolation]\nteleport-allowed-worlds = [\"jars\", \"lobby_limbo\", 3]\n",
        )
        .unwrap();
        assert_eq!(cfg.isolation.teleport_allowed_worlds, vec!["lobby_limbo".to_owned()]);
        assert_eq!(w.len(), 2, "{w:?}");
        let (_, w) = Config::from_toml("[isolation]\nteleport-allowed-worlds = \"x\"\n").unwrap();
        assert_eq!(w.len(), 1);
        let (_, w) = Config::from_toml(DEFAULT_CONFIG_TOML).unwrap();
        assert!(w.is_empty(), "{w:?}");
    }

    #[test]
    fn mirror_names_are_off_by_default_and_old_files_still_load() {
        let (cfg, w) = Config::from_toml("").unwrap();
        assert!(w.is_empty());
        assert!(!cfg.preview.markers.names);
        // A file from 1.3.0 (no `names` key) loads without a warning and gets the default.
        let (cfg, w) = Config::from_toml("[preview.markers]\nheads = true\nskins = false\n").unwrap();
        assert!(w.is_empty(), "{w:?}");
        assert!(!cfg.preview.markers.names && !cfg.preview.markers.skins);
        let (cfg, w) = Config::from_toml("[preview.markers]\nnames = true\n").unwrap();
        assert!(w.is_empty());
        assert!(cfg.preview.markers.names);
        let (cfg, w) = Config::from_toml(DEFAULT_CONFIG_TOML).unwrap();
        assert!(w.is_empty(), "{w:?}");
        assert!(!cfg.preview.markers.names);
    }

    #[test]
    fn blocks_keep_pairs_default_and_off() {
        let (cfg, w) = Config::from_toml("").unwrap();
        assert!(cfg.preview.blocks.keep_pairs);
        assert!(w.is_empty(), "{w:?}");
        let (cfg, w) = Config::from_toml("[preview.blocks]\nkeep-pairs = false\nnope = 1\n").unwrap();
        assert!(!cfg.preview.blocks.keep_pairs);
        assert_eq!(w.len(), 1, "{w:?}");
    }

    #[test]
    fn content_defaults_switches_and_bounds() {
        let (cfg, w) = Config::from_toml("").unwrap();
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(cfg.preview.content, ContentConfig::default());
        assert_eq!(cfg.preview.content.switches(), crate::preview::content_display::ContentSwitches::default());
        let (cfg, w) = Config::from_toml(
            "[preview.content]\nsigns = false\nmax-entities = 5\ntext-range = 2.5\nmax-text-bytes = 10\nwhat = 1\n",
        )
        .unwrap();
        let c = &cfg.preview.content;
        assert!(!c.signs && c.banners);
        assert_eq!((c.max_entities, c.text_range, c.max_text_bytes), (5, 2.5, 64));
        assert_eq!(w.len(), 2, "{w:?}");
        let (cfg, w) = Config::from_toml("[preview.content]\ntext-range = 0\nmax-entities = -3\n").unwrap();
        assert_eq!((cfg.preview.content.text_range, cfg.preview.content.max_entities), (0.0, 0));
        assert_eq!(w.len(), 1, "{w:?}");
    }

    #[test]
    fn fluids_defaults_modes_and_bad_colours() {
        let (cfg, w) = Config::from_toml("").unwrap();
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(cfg.preview.fluids, FluidsConfig::default());
        assert_eq!(cfg.preview.fluids.mode, FluidMode::Quads);
        let (cfg, w) = Config::from_toml(
            "[preview.fluids]\nmode = \"Blocks\"\nwater-color = \"#112233\"\nlava-color = \"zz\"\nwater-block = \"\"\n",
        )
        .unwrap();
        assert_eq!(cfg.preview.fluids.mode, FluidMode::Blocks);
        assert_eq!(cfg.preview.fluids.water_color, 0xFF11_2233);
        assert_eq!(cfg.preview.fluids.lava_color, 0xFFD4_5A12);
        assert_eq!(cfg.preview.fluids.water_block, "");
        assert_eq!(w.len(), 1, "{w:?}");
        let (cfg, w) = Config::from_toml("[preview.fluids]\nmode = \"off\"\nmode2 = 1\n").unwrap();
        assert_eq!(cfg.preview.fluids.mode, FluidMode::Off);
        assert_eq!(w.len(), 1);
        let (cfg, w) = Config::from_toml("[preview.fluids]\nmode = \"glass\"\n").unwrap();
        assert_eq!(cfg.preview.fluids.mode, FluidMode::Quads);
        assert_eq!(w.len(), 1);
    }

    #[test]
    fn lighting_defaults_clamps_and_warnings() {
        let (cfg, w) = Config::from_toml("").unwrap();
        assert!(w.is_empty());
        assert_eq!(cfg.preview.lighting, LightingConfig::default());
        assert_eq!(cfg.preview.lighting.mode, LightingMode::Real);
        assert_eq!(cfg.preview.lighting.min_block_light, 4);
        let (cfg, w) = Config::from_toml(
            "[preview.lighting]\nmode = \"FIXED\"\nmin-block-light = 99\nfixed-block-light = -3\nfixed-sky-light = 7\n",
        )
        .unwrap();
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(cfg.preview.lighting.mode, LightingMode::Fixed);
        assert_eq!(cfg.preview.lighting.min_block_light, 15);
        assert_eq!(cfg.preview.lighting.fixed_block_light, 0);
        assert_eq!(cfg.preview.lighting.fixed_sky_light, 7);
        let (cfg, w) = Config::from_toml("[preview.lighting]\nmode = \"dark\"\nbogus = 1\n").unwrap();
        assert_eq!(cfg.preview.lighting.mode, LightingMode::Real);
        assert_eq!(w.len(), 2, "{w:?}");
        let (cfg, _) = Config::from_toml("[preview.lighting]\nmode = \"client\"\n").unwrap();
        assert_eq!(cfg.preview.lighting.mode, LightingMode::Client);
    }

    #[test]
    fn voice_and_dh_defaults_clamps_and_warnings() {
        let cfg = Config::default();
        assert!(cfg.voice.enabled && cfg.voice.muffle && !cfg.voice.relay_whisper);
        assert_eq!((cfg.voice.out_gain, cfg.voice.in_gain, cfg.voice.in_boost), (0.4, 1.0, 1.3));
        assert_eq!((cfg.voice.carried_bystander_radius, cfg.voice.placed_range, cfg.voice.max_depth), (0.0, 0.0, 8));
        assert!(cfg.distant_horizons.enabled);
        assert_eq!(cfg.distant_horizons.interior_render_distance, 0);

        let (c, w) = Config::from_toml(
            r#"
[voice]
enabled = false
out-gain = 7.0
in-gain = 0.0
in-boost = 9
muffle = false
carried-bystander-radius = 99.5
placed-range = -3
relay-whisper = true
max-depth = 0
[distant-horizons]
enabled = false
interior-render-distance = 100000
"#,
        )
        .unwrap();
        assert!(w.is_empty(), "{w:?}");
        assert!(!c.voice.enabled && !c.voice.muffle && c.voice.relay_whisper);
        assert_eq!((c.voice.out_gain, c.voice.in_gain, c.voice.in_boost), (1.0, 0.1, 2.0));
        assert_eq!((c.voice.carried_bystander_radius, c.voice.placed_range, c.voice.max_depth), (16.0, 0.0, 1));
        assert!(!c.distant_horizons.enabled);
        assert_eq!(c.distant_horizons.interior_render_distance, 4096);

        let (c, _) = Config::from_toml("[voice]\nout-gain = 0.0\nmax-depth = 50\n[distant-horizons]\ninterior-render-distance = -5\n").unwrap();
        assert_eq!(c.voice.out_gain, 0.05);
        assert_eq!(c.voice.max_depth, 8);
        assert_eq!(c.distant_horizons.interior_render_distance, 0);

        // wrong types and unknown keys warn and fall back
        let (c, w) = Config::from_toml("[voice]\nenabled = 3\nbogus = 1\n[distant-horizons]\nextra = 1\n").unwrap();
        assert!(c.voice.enabled);
        assert_eq!(w.len(), 3, "{w:?}");
    }

}
