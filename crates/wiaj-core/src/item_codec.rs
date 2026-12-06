//! Pure persistent-data keys, literals, part encoding/decoding, and recipe shapes for jar items.
//!
//! Java: `JarItems` (pure subset).

use crate::assembly::{JarAssembly, JarPart};
use crate::error::CoreError;
use crate::ids::JarId;

/// Plugin key namespace (`"worldinajar"`).
///
/// Java: `plugin.yml` `name` lower-cased.
pub const NAMESPACE: &str = "worldinajar";

/// Persistent-data key marking a jar item (BYTE `1`).
///
/// Java: `JarItems.itemKey`.
pub const KEY_ITEM: &str = "worldinajar:jar";

/// Persistent-data key holding the bound jar UUID string.
///
/// Java: `JarItems.idKey`.
pub const KEY_ID: &str = "worldinajar:jar_id";

/// Persistent-data key holding the bounding-box width (INTEGER).
///
/// Java: `JarItems.widthKey`.
pub const KEY_WIDTH: &str = "worldinajar:jar_width";

/// Persistent-data key holding the bounding-box depth (INTEGER).
///
/// Java: `JarItems.depthKey`.
pub const KEY_DEPTH: &str = "worldinajar:jar_depth";

/// Persistent-data key holding the interior scale (INTEGER).
///
/// Java: `JarItems.scaleKey`.
pub const KEY_SCALE: &str = "worldinajar:jar_scale";

/// Persistent-data key holding encoded 6-int part tuples (INTEGER_ARRAY).
///
/// Java: `JarItems.partsKey`.
pub const KEY_PARTS: &str = "worldinajar:jar_parts";

/// Persistent-data key holding the part encoding format version (`2`).
///
/// Java: `JarItems.partsVersionKey`.
pub const KEY_PARTS_VERSION: &str = "worldinajar:jar_parts_version";

/// Persistent-data key holding the item epoch (INTEGER, written only when `> 0`; absent = `0`).
///
/// Port-only (plan 12 D): a recall raises the record's epoch, which makes every jar item made
/// before it a stale copy.
pub const KEY_EPOCH: &str = "worldinajar:jar_epoch";

/// Persistent-data key marking a portal-side item (BYTE `1`).
///
/// Java: `JarItems.portalSideKey`.
pub const KEY_PORTAL_SIDE: &str = "worldinajar:portal_side";

/// Current `jar_parts` encoding version (`2` = 6 ints per part).
///
/// Java: `JarItems.create` (`partsVersionKey = 2`).
pub const PARTS_FORMAT_VERSION: i32 = 2;

/// Shaped recipe key for crafting a blank jar.
///
/// Java: `JarItems.recipe`.
pub const RECIPE_KEY_JAR: &str = "worldinajar:world_jar";

/// Shaped recipe key for crafting a portal side.
///
/// Java: `JarItems.portalSideRecipeKey`.
pub const RECIPE_KEY_PORTAL_SIDE: &str = "worldinajar:portal_side";

/// Default display name of a single-cell jar item.
///
/// Java: `JarItems.create`.
pub const ITEM_NAME: &str = "World in a Jar";

/// Display name prefix of a multi-cell combined jar item.
///
/// Java: `JarItems.create` (`"Combined World Jar (" + dimensions + ")"`).
pub const COMBINED_ITEM_NAME_PREFIX: &str = "Combined World Jar";

/// Minecraft item id of a jar item (`"minecraft:glass"`).
///
/// Java: `Material.GLASS`.
pub const JAR_MATERIAL: &str = "minecraft:glass";

/// Maximum stack size of a jar item (`1`).
///
/// Java: `JarItems.create` (`meta.setMaxStackSize(1)`).
pub const JAR_MAX_STACK_SIZE: i32 = 1;

/// Display name of the portal-side item.
///
/// Java: `JarItems.createPortalSide`.
pub const PORTAL_SIDE_NAME: &str = "Jar Portal Side";

/// Single lore line of the portal-side item.
///
/// Java: `JarItems.createPortalSide`.
pub const PORTAL_SIDE_LORE: &str = "Right-click an exposed jar side to install";

/// Minecraft item id of the portal-side item (`"minecraft:purple_stained_glass_pane"`).
///
/// Java: `Material.PURPLE_STAINED_GLASS_PANE`.
pub const PORTAL_SIDE_MATERIAL: &str = "minecraft:purple_stained_glass_pane";

/// Minimum clamped item scale (`16`).
///
/// Java: `JarItems.scale` / `JarItems.create`.
pub const MIN_ITEM_SCALE: i32 = 8;

/// Maximum clamped item scale (`256`).
///
/// Java: `JarItems.scale` / `JarItems.create`.
pub const MAX_ITEM_SCALE: i32 = 256;

/// Default item scale (`32`).
///
/// Java: `JarItems.scale` / `JarItems.create`.
pub const DEFAULT_ITEM_SCALE: i32 = 32;

/// 3×3 U-shaped crafting recipe pattern for a blank World Jar.
///
/// Java: `JarItems.recipe`.
pub const JAR_RECIPE_PATTERN: [&str; 3] = ["G G", "G G", "GGG"];

/// Pattern symbol for the World Jar crafting ingredient (`'G'`).
///
/// Java: `JarItems.recipe`.
pub const JAR_RECIPE_INGREDIENT_KEY: char = 'G';

/// Ingredient item id for the World Jar recipe (`"minecraft:glass"`).
///
/// Java: `JarItems.recipe` (`Material.GLASS`).
pub const JAR_RECIPE_INGREDIENT: &str = "minecraft:glass";

/// 2×2 crafting recipe pattern for a Jar Portal Side.
///
/// Java: `JarItems.portalSideRecipe`.
pub const PORTAL_RECIPE_PATTERN: [&str; 2] = ["PP", "PP"];

/// Pattern symbol for the Jar Portal Side crafting ingredient (`'P'`).
///
/// Java: `JarItems.portalSideRecipe`.
pub const PORTAL_RECIPE_INGREDIENT_KEY: char = 'P';

/// Ingredient item id for the Jar Portal Side recipe (`"minecraft:glass_pane"`).
///
/// Java: `JarItems.portalSideRecipe` (`Material.GLASS_PANE`).
pub const PORTAL_RECIPE_INGREDIENT: &str = "minecraft:glass_pane";

/// Computes the display name for a jar item from its assembly and optional custom name.
///
/// Uses `custom_name` verbatim when non-blank; otherwise `"World in a Jar"` for single-cell
/// assemblies or `"Combined World Jar (WxHxD)"` for multi-cell assemblies.
///
/// Java: `JarItems.create`.
#[must_use]
pub fn display_name(assembly: &JarAssembly, custom_name: Option<&str>) -> String {
    if let Some(name) = custom_name
        && !name.trim().is_empty()
    {
        return name.to_owned();
    }
    if assembly.cells().len() == 1 {
        ITEM_NAME.to_owned()
    } else {
        format!(
            "{COMBINED_ITEM_NAME_PREFIX} ({}x{}x{})",
            assembly.width(),
            assembly.height(),
            assembly.depth()
        )
    }
}

/// Encodes `assembly`'s parts as flat 6-int tuples `(x, y, z, width, height, depth)` in part order.
///
/// Java: `JarItems.create` (`partsKey` encoding).
#[must_use]
pub fn encode_parts(assembly: &JarAssembly) -> Vec<i32> {
    let mut out = Vec::with_capacity(assembly.parts().len() * 6);
    for &part in assembly.parts() {
        out.push(part.x());
        out.push(part.y());
        out.push(part.z());
        out.push(part.width());
        out.push(part.height());
        out.push(part.depth());
    }
    out
}

/// Decodes flat 6-int part tuples into a validated, normalized [`JarAssembly`].
///
/// Only the v2 6-int format is supported (legacy 4-int format is dropped on Pumpkin);
/// an empty slice or a length not divisible by 6 returns [`CoreError::InvalidArgument`].
///
/// Java: `JarItems.assembly` (v2 path).
pub fn decode_parts(encoded: &[i32]) -> Result<JarAssembly, CoreError> {
    if encoded.is_empty() || !encoded.len().is_multiple_of(6) {
        return Err(CoreError::InvalidArgument(
            "Encoded jar parts must be a non-empty multiple of 6 integers".to_owned(),
        ));
    }
    let mut parts = Vec::with_capacity(encoded.len() / 6);
    for &[x, y, z, w, h, d] in encoded.as_chunks::<6>().0 {
        parts.push(JarPart::new(x, y, z, w, h, d)?);
    }
    JarAssembly::new(parts)?.normalized()
}

/// Decodes the legacy flat 4-int part tuples `(x, z, width, depth)` (single layer: `y = 0`,
/// `height = 1`) into a validated, normalized [`JarAssembly`].
///
/// Java: `JarItems.assembly` (legacy path, spec01 §13.5 step 4).
pub fn decode_legacy_parts(encoded: &[i32]) -> Result<JarAssembly, CoreError> {
    if encoded.is_empty() || !encoded.len().is_multiple_of(4) {
        return Err(CoreError::InvalidArgument(
            "Encoded legacy jar parts must be a non-empty multiple of 4 integers".to_owned(),
        ));
    }
    let mut parts = Vec::with_capacity(encoded.len() / 4);
    for &[x, z, w, d] in encoded.as_chunks::<4>().0 {
        parts.push(JarPart::new(x, 0, z, w, 1, d)?);
    }
    JarAssembly::new(parts)?.normalized()
}

/// Recognizes a jar item's assembly exactly like Java `JarItems.assembly` (spec01 §13.5):
///
/// 1. `parts_version >= 2` with a non-empty `parts` array of a multiple of 6 ints: the v2 6-int
///    tuples; invalid geometry (non-positive size, overlap, overflow) → `None`;
/// 2. no or an older version with a non-empty array of a multiple of 4 ints: the legacy 4-int
///    tuples; invalid geometry → `None`;
/// 3. anything else (no array, empty array, a length that does not fit the version): the
///    rectangle `width × depth` from `jar_width` / `jar_depth` (absent = `1`, at least `1`).
#[must_use]
pub fn decode_item_assembly(
    parts_version: Option<i32>,
    parts: Option<&[i32]>,
    width: Option<i32>,
    depth: Option<i32>,
) -> Option<JarAssembly> {
    if let (Some(v), Some(encoded)) = (parts_version, parts)
        && v >= PARTS_FORMAT_VERSION
        && !encoded.is_empty()
        && encoded.len().is_multiple_of(6)
    {
        return decode_parts(encoded).ok();
    }
    if let Some(encoded) = parts
        && parts_version.is_none_or(|v| v < PARTS_FORMAT_VERSION)
        && !encoded.is_empty()
        && encoded.len().is_multiple_of(4)
    {
        return decode_legacy_parts(encoded).ok();
    }
    JarAssembly::rectangle(width.unwrap_or(1).max(1), depth.unwrap_or(1).max(1)).ok()
}

/// What a stack is, as far as jar items go (plan 12 D). Every place that recognizes a jar item
/// goes through the plugin's `items::classify`, which builds this value from the item's custom
/// data and the repository's epoch for the jar.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum JarClass {
    /// Not a bound jar item (no jar data, or a blank jar without an id).
    NotJar,
    /// A valid jar item of the given jar.
    Fresh(JarId),
    /// A copy of the jar's item made before the jar was recalled: it must never act as the jar.
    Stale(JarId),
}

impl JarClass {
    /// The jar id of a valid item (`None` for [`JarClass::NotJar`] and [`JarClass::Stale`]).
    #[must_use]
    pub const fn fresh_id(self) -> Option<JarId> {
        match self {
            Self::Fresh(id) => Some(id),
            Self::NotJar | Self::Stale(_) => None,
        }
    }
}

/// Classifies a bound jar item: `item_epoch` is the epoch stored on the item (`0` when absent),
/// `record_epoch` the epoch of the jar's record (`None` when the repository does not know the
/// jar, which is left to the caller exactly as before plan 12: the item counts as fresh).
#[must_use]
pub const fn classify_epoch(id: JarId, item_epoch: u32, record_epoch: Option<u32>) -> JarClass {
    match record_epoch {
        Some(record) if item_epoch < record => JarClass::Stale(id),
        _ => JarClass::Fresh(id),
    }
}

/// Reads an item epoch stored as a (possibly negative) integer: anything below zero is `0`.
#[must_use]
pub fn item_epoch_from_int(raw: Option<i32>) -> u32 {
    raw.and_then(|v| u32::try_from(v).ok()).unwrap_or(0)
}

/// Clamps an item scale to `8..=256` (Java: `16..=256`; the port allows smaller rooms).
///
/// Java: `JarItems.scale` / `JarItems.create`.
#[must_use]
pub const fn clamp_item_scale(scale: i32) -> i32 {
    if scale < MIN_ITEM_SCALE {
        MIN_ITEM_SCALE
    } else if scale > MAX_ITEM_SCALE {
        MAX_ITEM_SCALE
    } else {
        scale
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_and_decode_parts_round_trip() {
        let assembly = JarAssembly::new(vec![
            JarPart::new(0, 0, 0, 2, 1, 1).unwrap(),
            JarPart::new(1, 1, 0, 1, 2, 1).unwrap(),
        ])
        .unwrap();
        let encoded = encode_parts(&assembly);
        assert_eq!(encoded, vec![0, 0, 0, 2, 1, 1, 1, 1, 0, 1, 2, 1]);
        assert_eq!(decode_parts(&encoded).unwrap(), assembly);

        // Decoded parts are normalized
        let shifted = vec![-2, 3, 5, 1, 1, 1, 0, 3, 5, 2, 1, 1];
        let decoded = decode_parts(&shifted).unwrap();
        assert_eq!(
            decoded.parts(),
            &[
                JarPart::new(0, 0, 0, 1, 1, 1).unwrap(),
                JarPart::new(2, 0, 0, 2, 1, 1).unwrap(),
            ]
        );
    }

    // Plan 13 D2 (spec01 §13.5): the recognition order of Java's `JarItems.assembly`.
    #[test]
    fn item_assembly_follows_the_java_decision_order() {
        let v2 = [0, 0, 0, 2, 1, 1, 0, 0, 1, 1, 1, 1];
        let a = decode_item_assembly(Some(2), Some(&v2), Some(9), Some(9)).unwrap();
        assert_eq!(a.parts().len(), 2);
        // legacy 4-int tuples (x, z, w, d): flat parts, y = 0, height 1; no version or version 1
        let legacy = [0, 0, 2, 1, 0, 1, 1, 1];
        for version in [None, Some(1), Some(0), Some(-5)] {
            let a = decode_item_assembly(version, Some(&legacy), None, None).unwrap();
            assert_eq!(a.parts().len(), 2, "version {version:?}");
            assert!(a.parts().iter().all(|p| p.y() == 0 && p.height() == 1));
        }
        // a v2 array under an old version is read as 4-int tuples only when 4 divides it
        assert_eq!(decode_item_assembly(None, Some(&[0, 0, 0, 1, 1, 1]), Some(3), Some(2)).unwrap().parts().len(), 1);
        let rect = decode_item_assembly(None, Some(&[0, 0, 0, 1, 1, 1]), Some(3), Some(2)).unwrap();
        assert_eq!((rect.width(), rect.depth()), (3, 2), "6 ints without a version: the width x depth fallback");
        // version 2 with a length that does not fit: the fallback rectangle
        let f = decode_item_assembly(Some(2), Some(&[1, 2, 3, 4, 5]), Some(2), None).unwrap();
        assert_eq!((f.width(), f.depth()), (2, 1));
        // no data at all: a single cell; width/depth below 1 count as 1
        assert_eq!(decode_item_assembly(None, None, None, None).unwrap(), JarAssembly::single());
        let one = decode_item_assembly(Some(2), Some(&[]), Some(0), Some(-4)).unwrap();
        assert_eq!((one.width(), one.depth()), (1, 1));
        // invalid geometry in a recognized array is a refusal, not a fallback
        assert!(decode_item_assembly(Some(2), Some(&[0, 0, 0, 0, 1, 1]), Some(2), Some(2)).is_none());
        assert!(decode_item_assembly(None, Some(&[0, 0, 0, 1]), Some(2), Some(2)).is_none());
        assert!(decode_item_assembly(None, Some(&[0, 0, 2, 1, 1, 0, 1, 1]), Some(2), Some(2)).is_none(), "overlap");
        // overflow never panics
        assert!(decode_item_assembly(Some(2), Some(&[i32::MAX, 0, 0, 2, 1, 1]), None, None).is_none());
        // the decoder is the only way an old item is read: the 6-int path is unchanged
        assert_eq!(decode_item_assembly(Some(2), Some(&encode_parts(&a)), None, None).unwrap(), a);
    }

    #[test]
    fn decode_parts_rejects_empty_legacy_4_int_and_invalid_geometry() {
        assert!(matches!(decode_parts(&[]), Err(CoreError::InvalidArgument(_))));
        // Legacy 4-int tuple dropped
        assert!(matches!(
            decode_parts(&[0, 0, 1, 1]),
            Err(CoreError::InvalidArgument(_))
        ));
        // Non-positive dimensions
        assert_eq!(
            decode_parts(&[0, 0, 0, 0, 1, 1]).unwrap_err(),
            CoreError::InvalidArgument("Jar part dimensions must be positive".to_owned())
        );
        // Overlapping parts
        assert_eq!(
            decode_parts(&[0, 0, 0, 2, 1, 1, 1, 0, 0, 1, 1, 1]).unwrap_err(),
            CoreError::InvalidArgument("Jar parts cannot overlap".to_owned())
        );
    }

    // Spec §17 #4 & #39: Records keep unclamped scale while item scale clamps to 16..=256
    #[test]
    fn quirk_record_scale_unclamped_vs_item_scale_clamped() {
        assert_eq!(clamp_item_scale(-10), 8);
        assert_eq!(clamp_item_scale(7), 8);
        assert_eq!(clamp_item_scale(8), 8);
        assert_eq!(clamp_item_scale(16), 16);
        assert_eq!(clamp_item_scale(32), 32);
        assert_eq!(clamp_item_scale(256), 256);
        assert_eq!(clamp_item_scale(500), 256);
    }

    #[test]
    fn epoch_classification() {
        let id = JarId::from_u128(7);
        // Unknown record: counts as fresh (call sites decide what an unknown jar means).
        assert_eq!(classify_epoch(id, 0, None), JarClass::Fresh(id));
        assert_eq!(classify_epoch(id, 5, None), JarClass::Fresh(id));
        // Record at epoch 0: every item is fresh.
        assert_eq!(classify_epoch(id, 0, Some(0)), JarClass::Fresh(id));
        // After one recall the old (epoch 0) items are stale, the new ones are fresh.
        assert_eq!(classify_epoch(id, 0, Some(1)), JarClass::Stale(id));
        assert_eq!(classify_epoch(id, 1, Some(1)), JarClass::Fresh(id));
        // An item newer than the record (record restored from an older backup) is not stale.
        assert_eq!(classify_epoch(id, 3, Some(1)), JarClass::Fresh(id));
        assert_eq!(classify_epoch(id, 1, Some(3)), JarClass::Stale(id));
        assert_eq!(JarClass::Fresh(id).fresh_id(), Some(id));
        assert_eq!(JarClass::Stale(id).fresh_id(), None);
        assert_eq!(JarClass::NotJar.fresh_id(), None);
    }

    #[test]
    fn item_epoch_defaults_and_clamps() {
        assert_eq!(item_epoch_from_int(None), 0);
        assert_eq!(item_epoch_from_int(Some(-4)), 0);
        assert_eq!(item_epoch_from_int(Some(0)), 0);
        assert_eq!(item_epoch_from_int(Some(12)), 12);
        assert_eq!(KEY_EPOCH, "worldinajar:jar_epoch");
    }

    #[test]
    fn display_name_and_constants_match_spec() {
        assert_eq!(display_name(&JarAssembly::single(), None), "World in a Jar");
        assert_eq!(display_name(&JarAssembly::single(), Some("   ")), "World in a Jar");
        assert_eq!(display_name(&JarAssembly::single(), Some("  Base  ")), "  Base  ");
        assert_eq!(
            display_name(&JarAssembly::rectangle(2, 1).unwrap(), None),
            "Combined World Jar (2x1x1)"
        );
        assert_eq!(JAR_RECIPE_PATTERN, ["G G", "G G", "GGG"]);
        assert_eq!(PORTAL_RECIPE_PATTERN, ["PP", "PP"]);
        assert_eq!(JAR_RECIPE_INGREDIENT, "minecraft:glass");
        assert_eq!(PORTAL_RECIPE_INGREDIENT, "minecraft:glass_pane");
    }
}
