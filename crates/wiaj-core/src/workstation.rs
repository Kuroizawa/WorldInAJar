//! Pure workstation click-guard predicate preventing jar and portal-side items from being
//! consumed as crafting or workstation ingredients.
//!
//! Java: `JarListener.onPrepareCraft`, `onCraft`, `onPrepareAnvil` (adapted to Pumpkin's
//! `InventoryClickEvent` per plan H4 and PARITY D6).

/// Classification of the currently open inventory window for ingredient protection.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum WindowKind {
    /// Player's own inventory window (`window_type == None`): 2×2 crafting inputs are slots `1..=4`.
    PlayerInventory,
    /// 3×3 crafting table (`Screen::Crafting`): inputs `1..=9`, player slots `>= 10`.
    Crafting,
    /// Autocrafter (`Screen::Crafter3x3`): inputs `0..=8`, player slots `>= 9`.
    Crafter3x3,
    /// Anvil (`Screen::Anvil`): slot `0` (rename) is allowed; material slot `1` is blocked,
    /// and shift-clicking from player slots `>= 3` is blocked because it can feed slot `1`.
    Anvil,
    /// Grindstone (`Screen::Grindstone`): inputs `0..=1`, player slots `>= 3`.
    Grindstone,
    /// Smithing table (`Screen::Smithing`): inputs `0..=2`, player slots `>= 4`.
    Smithing,
    /// Stonecutter (`Screen::Stonecutter`): input `0`, player slots `>= 2`.
    Stonecutter,
    /// Loom (`Screen::Loom`): inputs `0..=2`, player slots `>= 4`.
    Loom,
    /// Cartography table (`Screen::CartographyTable`): inputs `0..=1`, player slots `>= 3`.
    CartographyTable,
    /// Any other container or screen (chests, barrels, hoppers, etc.): never blocked here.
    Other,
}

/// Returns `true` if clicking `slot` (raw slot index) in `window` — with `shift` indicating a
/// shift-click (`ShiftLeft` / `ShiftRight`) — could place a jar or portal-side item into a
/// workstation ingredient slot.
///
/// Negative slots (outside-window clicks) always return `false`.
/// Anvil slot `0` is explicitly allowed so players can rename jars on an anvil (spec03 §A.21).
#[must_use]
pub const fn click_feeds_workstation(window: WindowKind, slot: i32, shift: bool) -> bool {
    if slot < 0 {
        return false;
    }
    match window {
        WindowKind::PlayerInventory => matches!(slot, 1..=4),
        WindowKind::Crafting => matches!(slot, 1..=9) || (shift && slot >= 10),
        WindowKind::Crafter3x3 => matches!(slot, 0..=8) || (shift && slot >= 9),
        WindowKind::Anvil => slot == 1 || (shift && slot >= 3),
        WindowKind::Grindstone => matches!(slot, 0..=1) || (shift && slot >= 3),
        WindowKind::Smithing => matches!(slot, 0..=2) || (shift && slot >= 4),
        WindowKind::Stonecutter => slot == 0 || (shift && slot >= 2),
        WindowKind::Loom => matches!(slot, 0..=2) || (shift && slot >= 4),
        WindowKind::CartographyTable => matches!(slot, 0..=1) || (shift && slot >= 3),
        WindowKind::Other => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outside_clicks_are_never_blocked() {
        for window in [
            WindowKind::PlayerInventory,
            WindowKind::Crafting,
            WindowKind::Crafter3x3,
            WindowKind::Anvil,
            WindowKind::Grindstone,
            WindowKind::Smithing,
            WindowKind::Stonecutter,
            WindowKind::Loom,
            WindowKind::CartographyTable,
            WindowKind::Other,
        ] {
            assert!(!click_feeds_workstation(window, -1, false));
            assert!(!click_feeds_workstation(window, -999, true));
        }
    }

    #[test]
    fn player_inventory_blocks_only_2x2_crafting_inputs() {
        assert!(!click_feeds_workstation(WindowKind::PlayerInventory, 0, false));
        for slot in 1..=4 {
            assert!(click_feeds_workstation(WindowKind::PlayerInventory, slot, false));
            assert!(click_feeds_workstation(WindowKind::PlayerInventory, slot, true));
        }
        // Armor, main inventory, hotbar, offhand are never crafting inputs (even on shift-click).
        for slot in [5, 8, 9, 36, 44, 45] {
            assert!(!click_feeds_workstation(WindowKind::PlayerInventory, slot, false));
            assert!(!click_feeds_workstation(WindowKind::PlayerInventory, slot, true));
        }
    }

    #[test]
    fn crafting_table_blocks_inputs_and_shift_clicks() {
        assert!(!click_feeds_workstation(WindowKind::Crafting, 0, false));
        assert!(!click_feeds_workstation(WindowKind::Crafting, 0, true));
        for slot in 1..=9 {
            assert!(click_feeds_workstation(WindowKind::Crafting, slot, false));
        }
        assert!(!click_feeds_workstation(WindowKind::Crafting, 10, false));
        assert!(click_feeds_workstation(WindowKind::Crafting, 10, true));
        assert!(click_feeds_workstation(WindowKind::Crafting, 45, true));
    }

    #[test]
    fn crafter_3x3_blocks_inputs_and_shift_clicks() {
        for slot in 0..=8 {
            assert!(click_feeds_workstation(WindowKind::Crafter3x3, slot, false));
        }
        assert!(!click_feeds_workstation(WindowKind::Crafter3x3, 9, false));
        assert!(click_feeds_workstation(WindowKind::Crafter3x3, 9, true));
    }

    #[test]
    fn anvil_allows_slot_0_rename_and_blocks_slot_1_and_shift_clicks() {
        assert!(!click_feeds_workstation(WindowKind::Anvil, 0, false));
        assert!(!click_feeds_workstation(WindowKind::Anvil, 0, true));
        assert!(click_feeds_workstation(WindowKind::Anvil, 1, false));
        assert!(click_feeds_workstation(WindowKind::Anvil, 1, true));
        assert!(!click_feeds_workstation(WindowKind::Anvil, 2, false));
        assert!(!click_feeds_workstation(WindowKind::Anvil, 2, true));
        assert!(!click_feeds_workstation(WindowKind::Anvil, 3, false));
        assert!(click_feeds_workstation(WindowKind::Anvil, 3, true));
    }

    #[test]
    fn grindstone_blocks_inputs_and_shift_clicks() {
        assert!(click_feeds_workstation(WindowKind::Grindstone, 0, false));
        assert!(click_feeds_workstation(WindowKind::Grindstone, 1, false));
        assert!(!click_feeds_workstation(WindowKind::Grindstone, 2, false));
        assert!(!click_feeds_workstation(WindowKind::Grindstone, 2, true));
        assert!(!click_feeds_workstation(WindowKind::Grindstone, 3, false));
        assert!(click_feeds_workstation(WindowKind::Grindstone, 3, true));
    }

    #[test]
    fn smithing_blocks_inputs_and_shift_clicks() {
        for slot in 0..=2 {
            assert!(click_feeds_workstation(WindowKind::Smithing, slot, false));
        }
        assert!(!click_feeds_workstation(WindowKind::Smithing, 3, false));
        assert!(!click_feeds_workstation(WindowKind::Smithing, 3, true));
        assert!(!click_feeds_workstation(WindowKind::Smithing, 4, false));
        assert!(click_feeds_workstation(WindowKind::Smithing, 4, true));
    }

    #[test]
    fn stonecutter_blocks_input_and_shift_clicks() {
        assert!(click_feeds_workstation(WindowKind::Stonecutter, 0, false));
        assert!(!click_feeds_workstation(WindowKind::Stonecutter, 1, false));
        assert!(!click_feeds_workstation(WindowKind::Stonecutter, 1, true));
        assert!(!click_feeds_workstation(WindowKind::Stonecutter, 2, false));
        assert!(click_feeds_workstation(WindowKind::Stonecutter, 2, true));
    }

    #[test]
    fn loom_blocks_inputs_and_shift_clicks() {
        for slot in 0..=2 {
            assert!(click_feeds_workstation(WindowKind::Loom, slot, false));
        }
        assert!(!click_feeds_workstation(WindowKind::Loom, 3, false));
        assert!(!click_feeds_workstation(WindowKind::Loom, 3, true));
        assert!(!click_feeds_workstation(WindowKind::Loom, 4, false));
        assert!(click_feeds_workstation(WindowKind::Loom, 4, true));
    }

    #[test]
    fn cartography_blocks_inputs_and_shift_clicks() {
        assert!(click_feeds_workstation(WindowKind::CartographyTable, 0, false));
        assert!(click_feeds_workstation(WindowKind::CartographyTable, 1, false));
        assert!(!click_feeds_workstation(WindowKind::CartographyTable, 2, false));
        assert!(!click_feeds_workstation(WindowKind::CartographyTable, 2, true));
        assert!(!click_feeds_workstation(WindowKind::CartographyTable, 3, false));
        assert!(click_feeds_workstation(WindowKind::CartographyTable, 3, true));
    }

    #[test]
    fn other_windows_never_block() {
        for slot in [0, 1, 2, 10, 54] {
            assert!(!click_feeds_workstation(WindowKind::Other, slot, false));
            assert!(!click_feeds_workstation(WindowKind::Other, slot, true));
        }
    }
}
