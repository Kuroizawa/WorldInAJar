//! Plan 05 stub for attaching a held jar onto a placed jar (replaced by Plan 06).

use pumpkin_plugin_api::{ItemStack, Player};
use wiaj_core::face::Face;
use wiaj_core::record::JarRecord;

use crate::text::{self, msg};

/// Stub for spec03 §A.31 `attach` (Plan 05 E2; replaced in Plan 06).
pub fn attach(
    player: &Player,
    _target: &JarRecord,
    _clicked: [i32; 3],
    _face: Face,
    _held: &ItemStack,
) {
    text::send_player(player, msg::NOT_AVAILABLE_YET);
}
