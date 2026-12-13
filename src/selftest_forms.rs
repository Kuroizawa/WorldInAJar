//! Plan 18 selftests of the form table (`preview_forms`, `preview_forms_registry`). Called from
//! [`crate::selftest`].

use pumpkin_plugin_api::world;
use tracing::info;
use wiaj_core::preview::form::{self, FluidKind, Liquid};

use crate::interior::palette;
use crate::state;

fn resolve(raw: &str) -> Result<u16, String> {
    palette::string_to_state(raw).ok_or_else(|| format!("'{raw}' does not resolve"))
}

/// `preview_forms`: real states of chests, doors, beds and pistons get the expected pair offset
/// and stand-alone state through the plugin's palette glue (host lookups included).
pub fn check_forms() -> Result<(), String> {
    let cases: [(&str, [i8; 3], Option<&str>); 8] = [
        ("minecraft:chest[facing=north,type=left,waterlogged=false]", [1, 0, 0], Some("minecraft:chest[facing=north,type=single,waterlogged=false]")),
        ("minecraft:chest[facing=east,type=right,waterlogged=false]", [0, 0, -1], Some("minecraft:chest[facing=east,type=single,waterlogged=false]")),
        ("minecraft:trapped_chest[facing=south,type=left,waterlogged=false]", [-1, 0, 0], Some("minecraft:trapped_chest[facing=south,type=single,waterlogged=false]")),
        ("minecraft:oak_door[facing=north,half=lower,hinge=left,open=false,powered=false]", [0, 1, 0], None),
        ("minecraft:oak_door[facing=north,half=upper,hinge=left,open=false,powered=false]", [0, -1, 0], None),
        ("minecraft:red_bed[facing=west,occupied=false,part=foot]", [-1, 0, 0], None),
        ("minecraft:piston[extended=true,facing=up]", [0, 1, 0], Some("minecraft:piston[extended=false,facing=up]")),
        ("minecraft:piston_head[facing=up,short=false,type=normal]", [0, -1, 0], None),
    ];
    let mut ids = Vec::new();
    for (raw, _, alone) in &cases {
        ids.push(resolve(raw)?);
        if let Some(a) = alone {
            resolve(a)?;
        }
    }
    let water = resolve("minecraft:water[level=0]")?;
    let stairs = resolve("minecraft:oak_stairs[facing=north,half=bottom,shape=straight,waterlogged=true]")?;
    let sign = resolve("minecraft:oak_wall_sign[facing=east,waterlogged=false]")?;
    let single = resolve("minecraft:chest[facing=north,type=single,waterlogged=false]")?;
    let mut all = ids.clone();
    all.extend([water, stairs, sign, single]);
    palette::ensure_preview_facts(&all);
    let forms = state::with_palette(|p| p.facts.forms.clone()).ok_or("palette unavailable")?;
    for ((raw, offset, alone), id) in cases.iter().zip(ids.iter()) {
        let want_alone = match alone {
            Some(a) => Some(resolve(a)?),
            None => None,
        };
        let got = forms.link(*id);
        if got != Some((*offset, want_alone)) {
            return Err(format!("{raw}: link {got:?}, expected {:?}", (offset, want_alone)));
        }
    }
    if forms.link(single).is_some() {
        return Err("a single chest has a link".into());
    }
    if forms.fluid(water) != Some((FluidKind::Water, 0)) || forms.fluid(stairs) != Some((FluidKind::Water, 0)) {
        return Err(format!("fluids: water {:?}, waterlogged stairs {:?}", forms.fluid(water), forms.fluid(stairs)));
    }
    match forms.content(sign) {
        Some(c) if c.yaw16 == 12 => {}
        other => return Err(format!("wall sign facing east: content {other:?}")),
    }
    info!("SELFTEST INFO preview_forms: {} states with a form recorded", forms.len());
    Ok(())
}

/// `preview_forms_registry`: every state of the server's registry (ids from 1 until the host
/// knows none) against the rules of the form table, so a block a new Minecraft version adds is
/// caught: a state with a pair property (`type=left/right`, `half=upper/lower`, `part=head/foot`,
/// `extended=true`) and no link; a fluid-only block that is not water, lava or a bubble column; a
/// block with a `rotation` 0..=15 property or a name ending in sign, banner, head or skull that no
/// content rule claims or excludes; a name of `INVISIBLE_BLOCKS` that no longer resolves. Uses the
/// host directly (no cache is filled). About two host calls per state.
pub fn check_forms_registry() -> Result<(), String> {
    let mut problems: Vec<String> = Vec::new();
    let mut states = 0u32;
    let mut linked = 0u32;
    let mut fluids = 0u32;
    let mut contents = 0u32;
    let mut id: u16 = 1;
    while let Some(bs) = world::get_block_state_by_id(id) {
        states = states.saturating_add(1);
        let Some(info) = world::block_state_to_info(id) else {
            problems.push(format!("state {id}: no info"));
            break;
        };
        let name = info.name.strip_prefix("minecraft:").unwrap_or(&info.name).to_owned();
        let liquid = match (bs.is_liquid, bs.outline_shapes.is_empty()) {
            (false, _) => Liquid::No,
            (true, true) => Liquid::Only,
            (true, false) => Liquid::Wet,
        };
        let d = form::derive(&name, &info.properties, liquid);
        let has = |k: &str, values: &[&str]| info.properties.iter().any(|(pk, pv)| pk == k && values.contains(&pv.as_str()));
        let pair_prop = has("type", &["left", "right"])
            || has("half", &["upper", "lower"])
            || has("part", &["head", "foot"])
            || has("extended", &["true"]);
        if pair_prop && d.link.is_none() && problems.len() < 8 {
            problems.push(format!("{name} (state {id}) has a pair property and no link"));
        }
        if liquid == Liquid::Only && !matches!(name.as_str(), "water" | "lava" | "bubble_column") && problems.len() < 8 {
            problems.push(format!("{name} is a fluid-only block the previews do not know"));
        }
        if form::wants_content_rule(&name, &info.properties)
            && d.content.is_none()
            && !form::content_excluded(&name)
            && problems.len() < 8
        {
            problems.push(format!("{name} (state {id}) looks like a content block and no rule claims it"));
        }
        linked = linked.saturating_add(u32::from(d.link.is_some()));
        fluids = fluids.saturating_add(u32::from(d.fluid.is_some()));
        contents = contents.saturating_add(u32::from(d.content.is_some()));
        let Some(next) = id.checked_add(1) else {
            break;
        };
        id = next;
    }
    for name in palette::INVISIBLE_BLOCKS {
        if world::resolve_block_state(&format!("minecraft:{name}"), &[]).is_none() {
            problems.push(format!("INVISIBLE_BLOCKS: '{name}' no longer resolves"));
        }
    }
    if states < 1000 {
        problems.push(format!("only {states} states found"));
    }
    if !problems.is_empty() {
        problems.dedup();
        return Err(problems.join("; "));
    }
    info!("SELFTEST INFO preview_forms_registry: {states} states, {linked} linked, {fluids} with a fluid, {contents} with a content");
    Ok(())
}
