//! Plan 18 phase 6 selftest `content_roundtrip`: a sign, a banner with a pattern and a head with a
//! profile are written through the host's `set-block-entity-nbt`, read back through
//! `get-block-entity-nbt` and parsed into content records, which must say what was written.
//! Run by a player (`/jar selftest content_roundtrip`, bot scenario): the scratch blocks go into
//! free air above them and are removed again.

use pumpkin_plugin_api::Player;
use pumpkin_plugin_api::world::{BlockFlags, BlockPos};
use tracing::{error, info};
use wiaj_core::preview::content::{self, Content, Tag};
use wiaj_core::preview::form::ContentKind;

use crate::interior::palette;
use crate::state;

fn s(v: &str) -> Tag {
    Tag::String(v.to_owned())
}

fn c(entries: Vec<(&str, Tag)>) -> Tag {
    Tag::Compound(entries.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

fn side(lines: [&str; 4], color: &str, glow: bool) -> Tag {
    c(vec![
        ("has_glowing_text", Tag::Byte(i8::from(glow))),
        ("color", s(color)),
        ("messages", Tag::List(8, lines.iter().map(|l| s(l)).collect())),
    ])
}

/// One scratch block: its state, the NBT written and the check of the record read back.
struct Case {
    name: &'static str,
    state: &'static str,
    kind: ContentKind,
    nbt: Tag,
    check: fn(&Content) -> Result<(), String>,
}

fn line(side: Option<&content::SignSide>, i: usize) -> String {
    side.and_then(|s| s.lines.get(i))
        .and_then(|l| content::parse_network_tag(l))
        .map(|t| content::plain_text(&t))
        .unwrap_or_default()
}

fn cases() -> Vec<Case> {
    vec![
        Case {
            name: "sign",
            state: "minecraft:oak_sign[rotation=0,waterlogged=false]",
            kind: ContentKind::Sign { wall: false, hanging: false },
            nbt: c(vec![
                ("id", s("minecraft:sign")),
                ("front_text", side(["Front", "", "two", ""], "red", true)),
                ("back_text", side(["", "", "", "Back"], "black", false)),
                ("is_waxed", Tag::Byte(0)),
            ]),
            check: |rec| match rec {
                Content::Sign { front: Some(f), back: Some(b) } => {
                    let got = (line(Some(f), 0), line(Some(f), 2), line(Some(b), 3), f.dye, f.glowing, b.dye, b.glowing);
                    if got == ("Front".into(), "two".into(), "Back".into(), 14, true, 15, false) {
                        Ok(())
                    } else {
                        Err(format!("sign read back as {got:?}"))
                    }
                }
                other => Err(format!("sign read back as {other:?}")),
            },
        },
        Case {
            name: "banner",
            state: "minecraft:white_banner[rotation=0]",
            kind: ContentKind::Banner { wall: false },
            nbt: c(vec![
                ("id", s("minecraft:banner")),
                ("patterns", Tag::List(10, vec![c(vec![("pattern", s("minecraft:stripe_top")), ("color", s("red"))])])),
            ]),
            check: |rec| match rec {
                Content::Banner { layers } if layers.len() == 1
                    && layers.first().is_some_and(|l| l.asset == "minecraft:stripe_top" && l.dye == 14) =>
                {
                    Ok(())
                }
                other => Err(format!("banner read back as {other:?}")),
            },
        },
        Case {
            name: "head",
            state: "minecraft:player_head[powered=false,rotation=0]",
            kind: ContentKind::Head { wall: false },
            nbt: c(vec![
                ("id", s("minecraft:skull")),
                (
                    "profile",
                    c(vec![
                        ("name", s("Tester")),
                        ("id", Tag::IntArray(vec![1, 2, 3, 4])),
                        ("properties", Tag::List(10, vec![c(vec![("name", s("textures")), ("value", s("e30="))])])),
                    ]),
                ),
            ]),
            check: |rec| match rec {
                Content::Head { profile }
                    if profile.name.as_deref() == Some("Tester")
                        && profile.id == Some([1, 2, 3, 4])
                        && profile.properties.first().is_some_and(|p| p.name == "textures" && p.value == "e30=") =>
                {
                    Ok(())
                }
                other => Err(format!("head read back as {other:?}")),
            },
        },
    ]
}

/// `/jar selftest content_roundtrip`.
pub async fn run_content_roundtrip(player: &Player) {
    match roundtrip(player).await {
        Ok(()) => info!("SELFTEST OK content_roundtrip"),
        Err(e) => error!("SELFTEST FAIL content_roundtrip: {e}"),
    }
}

async fn roundtrip(player: &Player) -> Result<(), String> {
    let world = player.get_world();
    let world_name = crate::worlds::key_of(&world);
    let pp = player.get_position();
    let base = [pp.0.floor() as i32, pp.1.floor() as i32 + 3, pp.2.floor() as i32];
    let cases = cases();
    let mut placed: Vec<([i32; 3], u16)> = Vec::new();
    let result: Result<(), String> = async {
        for (i, case) in cases.iter().enumerate() {
            let pos = [base[0].saturating_add(i32::try_from(i).unwrap_or(0) * 2), base[1], base[2]];
            let bp = BlockPos { x: pos[0], y: pos[1], z: pos[2] };
            if !world.is_chunk_loaded(bp.x >> 4, bp.z >> 4) {
                return Err(format!("{}: the chunk above the player is not loaded", case.name));
            }
            let original = world.get_block_state_id(bp);
            if !palette::is_air(original) {
                return Err(format!("{}: no free air at {pos:?}", case.name));
            }
            let state_id = palette::string_to_state(case.state).ok_or_else(|| format!("{} does not resolve", case.state))?;
            if palette::content_kind_of(state_id) != Some(case.kind) {
                return Err(format!("{}: the form table gives {:?}", case.state, palette::content_kind_of(state_id)));
            }
            state::with_drop(|d| d.in_flight.insert((world_name.clone(), pos)));
            world.set_block_state(bp, state_id, BlockFlags::NOTIFY_LISTENERS).await;
            placed.push((pos, original));
            world
                .set_block_entity_nbt(bp, &content::write_unnamed(&case.nbt))
                .map_err(|e| format!("{}: set-block-entity-nbt: {e}", case.name))?;
            let back = world.get_block_entity_nbt(bp).ok_or_else(|| format!("{}: no block entity NBT read back", case.name))?;
            let rec = content::parse(case.kind, &back).ok_or_else(|| format!("{}: the NBT read back has no content ({} bytes)", case.name, back.len()))?;
            (case.check)(&rec).map_err(|e| format!("{}: {e}", case.name))?;
            // The cache codec keeps it.
            if content::decode_record(&content::encode_record(&rec)).as_ref() != Some(&rec) {
                return Err(format!("{}: the record does not survive its codec", case.name));
            }
        }
        Ok(())
    }
    .await;
    for (pos, original) in placed {
        world
            .set_block_state(
                BlockPos { x: pos[0], y: pos[1], z: pos[2] },
                original,
                BlockFlags::NOTIFY_LISTENERS | BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK,
            )
            .await;
        state::with_drop(|d| d.in_flight.remove(&(world_name.clone(), pos)));
    }
    result
}
