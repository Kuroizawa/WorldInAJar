//! Pure formatting for `/jar list` output lines.
//!
//! Java: `JarCommand` `/jar list` (spec02 §4.2, §4.5).

use crate::record::JarRecord;

/// Formats the `/jar list` header line (`§6World jars (<count>):`).
#[must_use]
pub fn format_list_header(count: usize) -> String {
    format!("§6World jars ({count}):")
}

/// Formats a single `/jar list` record line verbatim per Java `JarCommand`:
///
/// `§e<id>[ §f"<name>"] §7owner=<uuid> state=<placed|item> outside=<world>:<x>,<y>,<z> cell=<n> scale=<n> size=<w>x<h>x<d> parts=<n> portal=<x>,<y>,<z>,<FACE>|none`
#[must_use]
pub fn format_list_entry(record: &JarRecord) -> String {
    let mut out = format!("§e{}", record.id());
    if let Some(name) = record.name() {
        out.push_str(" §f\"");
        out.push_str(name);
        out.push('"');
    }
    let owner = match record.owner() {
        Some(id) => id.to_string(),
        None => "null".to_owned(),
    };
    let state = if record.placed() { "placed" } else { "item" };
    // Plan 19: a placed jar prints its portal as seen outside (turned cell and face); a carried
    // jar has no outside, so its portal is printed in the interior frame.
    let (door_face, door_cell) = if record.placed() {
        (record.outside_door_face(), record.outside_door_cell())
    } else {
        (record.interior_door_face(), record.interior_door_cell())
    };
    let portal = match door_face {
        Some(face) => format!(
            "{},{},{},{}",
            door_cell.x(),
            door_cell.y(),
            door_cell.z(),
            face
        ),
        None => "none".to_owned(),
    };
    // The size of the footprint as it stands (outside frame; the interior one while carried
    // is the same shape turned).
    let size = if record.placed() { record.outside_assembly() } else { record.interior_assembly() };
    out.push_str(&format!(
        " §7owner={owner} state={state} outside={}:{},{},{} cell={} scale={} size={}x{}x{} parts={} portal={portal}",
        crate::world_key::display_name(record.world()),
        record.x(),
        record.y(),
        record.z(),
        record.cell(),
        record.scale(),
        size.width(),
        size.height(),
        size.depth(),
        record.interior_parts().len(),
    ));
    if !record.rotation().is_identity() || record.front().is_some() {
        out.push_str(&format!(" rotation={}", record.rotation()));
        if let Some(front) = record.front() {
            out.push_str(&format!(" front={front}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assembly::JarPart;
    use crate::face::Face;
    use crate::ids::{JarId, PlayerId};

    #[test]
    fn header_matches_spec() {
        assert_eq!(format_list_header(0), "§6World jars (0):");
        assert_eq!(format_list_header(3), "§6World jars (3):");
    }

    #[test]
    fn placed_named_jar_with_portal_matches_spec_example() {
        let jar_id = JarId::parse("11111111-2222-3333-4444-555555555555").unwrap();
        let owner_id = PlayerId::parse("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee").unwrap();
        let record = JarRecord::new_with_meta(
            jar_id,
            Some(owner_id),
            "world",
            10,
            64,
            -3,
            Some(Face::North),
            0,
            0,
            0,
            0,
            32,
            vec![JarPart::new(0, 0, 0, 1, 1, 1).unwrap()],
            true,
            Some("My Jar".to_owned()),
            None,
            None,
        )
        .unwrap();

        assert_eq!(
            format_list_entry(&record),
            "§e11111111-2222-3333-4444-555555555555 §f\"My Jar\" §7owner=aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee state=placed outside=world:10,64,-3 cell=0 scale=32 size=1x1x1 parts=1 portal=0,0,0,NORTH"
        );
    }

    #[test]
    fn carried_unnamed_multi_part_jar_without_portal_and_no_owner() {
        let jar_id = JarId::parse("00000000-0000-0000-0000-000000000001").unwrap();
        let record = JarRecord::new(
            jar_id,
            None,
            "world_nether",
            -5,
            100,
            42,
            None,
            0,
            0,
            0,
            7,
            64,
            vec![
                JarPart::new(0, 0, 0, 2, 1, 1).unwrap(),
                JarPart::new(1, 1, 0, 1, 2, 1).unwrap(),
            ],
            false,
        )
        .unwrap();

        assert_eq!(
            format_list_entry(&record),
            "§e00000000-0000-0000-0000-000000000001 §7owner=null state=item outside=world_nether:-5,100,42 cell=7 scale=64 size=2x3x1 parts=2 portal=none"
        );
    }
}
