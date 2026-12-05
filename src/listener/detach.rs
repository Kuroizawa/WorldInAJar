//! Plan 05 stub for sneak-detaching one part of a multi-part jar (replaced by Plan 06).

use pumpkin_plugin_api::world::BlockPos;
use pumpkin_plugin_api::{Player, Server};
use wiaj_core::record::JarRecord;

use crate::interior::palette;
use crate::listener::no_physics_flags;
use crate::text::{self, msg};

/// Stub for spec03 §A.32 `detachPart` (Plan 05 D2; replaced in Plan 06).
///
/// Sends `msg::NOT_AVAILABLE_YET` and restores the broken glass block if its chunk is loaded.
pub fn detach_part(server: &Server, player: Option<&Player>, jar: &JarRecord, pos: [i32; 3]) {
    if let Some(p) = player {
        text::send_player(p, msg::NOT_AVAILABLE_YET);
    }
    let Some(world) = server.get_world_by_name(jar.world()) else {
        return;
    };
    if world.get_chunk(pos[0] >> 4, pos[2] >> 4).is_none() {
        return;
    }
    if let Some(glass_id) = palette::glass_state_id() {
        world.set_block_state(
            BlockPos {
                x: pos[0],
                y: pos[1],
                z: pos[2],
            },
            glass_id,
            no_physics_flags(),
        );
    }
}
