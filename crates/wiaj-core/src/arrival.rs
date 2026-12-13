//! Safe arrival (plan 17): where a body may be put down without standing inside a block.
//!
//! Every way the plugin places a player (or a mob, or an item) has an *intended point*: the spot
//! behind a jar's door, the spot a session remembers, the spot in front of the door outside. A
//! player may have built over that spot since; arriving there suffocates them. [`find`] keeps the
//! intended point when it is suitable and otherwise looks for the nearest suitable one.
//!
//! **Suitable** ([`Body`] at feet position `p`):
//! * the body's box (`half_width` around `p` horizontally, `height` up from `p`) overlaps no
//!   collision box of any block (the blocks' own collision shapes: slabs, carpets, snow layers,
//!   open trapdoors, fences 1.5 high, doors are what the shapes say, nothing is matched by name);
//! * every block the box touches may be used ([`Blocks::allowed`]: inside the jar's room for the
//!   interior, near the intended point outside) and is known ([`Lookup::Unknown`] = not loaded);
//! * no block the box touches (grown by [`TOUCH`], for a cactus) and no block it stands on is a
//!   hazard ([`BlockShape::hazard`]; lava, fire, campfires, magma, cactus, berry bushes, powder
//!   snow, wither roses, portals: [`hazard_block`]);
//! * with `needs_support`, a collision box under the footprint whose top is at most [`MAX_DROP`]
//!   below the feet (the barrier floor of a jar counts: it is the room's floor).
//!
//! Water is not a hazard: a room the owner flooded is entered in water, as before.
//!
//! **Search order** ([`find`]): the intended point if suitable; else candidates are the centres
//! of block columns, feet [`LIFT`] above a collision surface in that column. The metric is
//! `dx² + dz² + dy²`: `dx`, `dz` the column offset from the intended point's column (blocks), `dy`
//! the height difference of the feet. Columns are visited ring by ring around the start column
//! (Chebyshev rings: a square spiral); the search stops once a ring cannot hold anything nearer
//! than the best found (`r² > best`). Ties: the higher feet first (on top of a build rather than
//! under it), then the lower `dx² + dz²`, then the angle from `+x` counter-clockwise: the result is
//! deterministic.
//!
//! **Budget**: at most `budget` block lookups per search; when it runs out the best candidate found
//! so far is returned, or [`Found::Nothing`] with `exhausted`.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;

/// Width of a standing player's box / 2.
pub const PLAYER_HALF_WIDTH: f64 = 0.3;
/// Height of a standing player's box.
pub const PLAYER_HEIGHT: f64 = 1.8;
/// Largest drop from the feet to the surface below that still counts as standing.
pub const MAX_DROP: f64 = 1.0;
/// Feet of a found candidate are this far above the surface they stand on.
pub const LIFT: f64 = 0.01;
/// Margin used when testing overlaps: shapes that only touch do not collide.
pub const EPS: f64 = 1e-4;
/// The box is grown by this much when looking for hazards (a cactus hurts on contact).
pub const TOUCH: f64 = 0.01;
/// Default lookup budget of one search inside a jar (snapshot reads, no host call).
pub const INTERIOR_BUDGET: u32 = 20_000;
/// Default lookup budget of one search outside (each lookup is a host call).
pub const OUTSIDE_BUDGET: u32 = 96;
/// Search radius outside around the intended point (blocks, horizontally).
pub const OUTSIDE_RADIUS: i32 = 3;
/// Search range outside below and above the intended point (blocks).
pub const OUTSIDE_DOWN: i32 = 3;
/// See [`OUTSIDE_DOWN`].
pub const OUTSIDE_UP: i32 = 3;

/// A box in block-local coordinates (a fence reaches `max[1] = 1.5`).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct LocalBox {
    pub min: [f64; 3],
    pub max: [f64; 3],
}

impl LocalBox {
    /// A box from its corners.
    #[must_use]
    pub const fn new(min: [f64; 3], max: [f64; 3]) -> Self {
        Self { min, max }
    }

    /// The full cube.
    #[must_use]
    pub const fn full() -> Self {
        Self::new([0.0; 3], [1.0; 3])
    }
}

/// A fluid in a block.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum Fluid {
    #[default]
    None,
    Water,
    Lava,
}

/// What [`find`] needs of a block state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockShape {
    /// Collision boxes, block-local.
    pub boxes: Vec<LocalBox>,
    /// Hurts or moves a body inside or on it.
    pub hazard: bool,
    pub fluid: Fluid,
}

impl BlockShape {
    /// Air.
    #[must_use]
    pub fn air() -> Self {
        Self::default()
    }

    /// A full solid cube.
    #[must_use]
    pub fn solid() -> Self {
        Self {
            boxes: vec![LocalBox::full()],
            ..Self::default()
        }
    }

    /// Builds the shape from what the server says of a state: its name (with or without
    /// `minecraft:`), properties, collision boxes and whether it is a liquid.
    #[must_use]
    pub fn from_state(name: &str, properties: &[(String, String)], boxes: Vec<LocalBox>, is_liquid: bool) -> Self {
        let bare = name.strip_prefix("minecraft:").unwrap_or(name);
        let waterlogged = properties.iter().any(|(k, v)| k == "waterlogged" && v == "true");
        let fluid = if bare == "lava" || bare == "lava_cauldron" {
            Fluid::Lava
        } else if (is_liquid && bare == "water") || waterlogged || bare == "bubble_column" {
            Fluid::Water
        } else {
            Fluid::None
        };
        Self {
            boxes,
            hazard: hazard_block(bare, properties),
            fluid,
        }
    }
}

/// Blocks a body must not arrive in or on. The server gives no "hurts" property, so this short
/// list is unavoidable; it is matched on the bare block name (and `lit` for campfires).
#[must_use]
pub fn hazard_block(name: &str, properties: &[(String, String)]) -> bool {
    let bare = name.strip_prefix("minecraft:").unwrap_or(name);
    match bare {
        "lava" | "lava_cauldron" | "fire" | "soul_fire" | "magma_block" | "cactus" | "sweet_berry_bush"
        | "powder_snow" | "wither_rose" | "nether_portal" | "end_portal" | "end_gateway" => true,
        "campfire" | "soul_campfire" => !properties.iter().any(|(k, v)| k == "lit" && v == "false"),
        _ => false,
    }
}

/// One block lookup.
#[derive(Clone, Debug)]
pub enum Lookup {
    /// Not loaded / not readable: never arrive touching it.
    Unknown,
    Shape(Arc<BlockShape>),
}

/// The block source of a search.
pub trait Blocks {
    /// The block at `p` (world block coordinates).
    fn shape(&mut self, p: [i32; 3]) -> Lookup;
    /// Whether a body may occupy block `p` (the room, the search area).
    fn allowed(&self, p: [i32; 3]) -> bool;
}

/// The body to place.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Body {
    pub half_width: f64,
    pub height: f64,
    /// Needs something to stand on within [`MAX_DROP`] (players, mobs; not items).
    pub needs_support: bool,
}

impl Body {
    /// A standing player.
    pub const PLAYER: Self = Self {
        half_width: PLAYER_HALF_WIDTH,
        height: PLAYER_HEIGHT,
        needs_support: true,
    };
}

/// Where the search may look: inclusive block bounds (the room's, or a box around the point).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Bounds {
    pub min: [i32; 3],
    pub max: [i32; 3],
}

impl Bounds {
    /// Whether block `p` lies within the bounds.
    #[must_use]
    pub fn contains(&self, p: [i32; 3]) -> bool {
        p.iter().zip(&self.min).zip(&self.max).all(|((v, lo), hi)| v >= lo && v <= hi)
    }
}

/// The result of [`find`].
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Found {
    /// The intended point is suitable: keep it.
    Intended,
    /// The nearest suitable point (feet position).
    At([f64; 3]),
    /// No suitable point in the bounds (`exhausted`: the budget ended first).
    Nothing { exhausted: bool },
}

/// Counts lookups; a lookup past the budget is [`Lookup::Unknown`].
struct Budgeted<'a, B: Blocks> {
    blocks: &'a mut B,
    left: u32,
    exhausted: bool,
    memo: HashMap<[i32; 3], Lookup>,
}

impl<B: Blocks> Budgeted<'_, B> {
    fn shape(&mut self, p: [i32; 3]) -> Lookup {
        if let Some(l) = self.memo.get(&p) {
            return l.clone();
        }
        if self.left == 0 {
            self.exhausted = true;
            return Lookup::Unknown;
        }
        self.left -= 1;
        let l = self.blocks.shape(p);
        self.memo.insert(p, l.clone());
        l
    }
}

fn floor_i(v: f64) -> i32 {
    // Coordinates of a jar world fit an i32 by a wide margin; saturating casts never panic.
    v.floor() as i32
}

/// The world box of `body` with feet at `p`, grown by `grow`.
fn body_box(body: &Body, p: [f64; 3], grow: f64) -> ([f64; 3], [f64; 3]) {
    let hw = body.half_width + grow;
    (
        [p[0] - hw, p[1] - grow, p[2] - hw],
        [p[0] + hw, p[1] + body.height + grow, p[2] + hw],
    )
}

fn overlaps(a: ([f64; 3], [f64; 3]), b: ([f64; 3], [f64; 3])) -> bool {
    a.0.iter().zip(&b.1).all(|(lo, hi)| *lo < *hi - EPS) && a.1.iter().zip(&b.0).all(|(hi, lo)| *hi > *lo + EPS)
}

fn world_box(p: [i32; 3], b: &LocalBox) -> ([f64; 3], [f64; 3]) {
    let o = [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])];
    (
        [o[0] + b.min[0], o[1] + b.min[1], o[2] + b.min[2]],
        [o[0] + b.max[0], o[1] + b.max[1], o[2] + b.max[2]],
    )
}

/// Block range touched by a box (a fence below reaches 0.5 into the next block: one extra layer).
fn block_range(bx: ([f64; 3], [f64; 3])) -> ([i32; 3], [i32; 3]) {
    (
        [floor_i(bx.0[0]), floor_i(bx.0[1]).saturating_sub(1), floor_i(bx.0[2])],
        [floor_i(bx.1[0] - EPS), floor_i(bx.1[1] - EPS), floor_i(bx.1[2] - EPS)],
    )
}

/// Whether `body` with feet at `p` is suitable (see the module docs).
fn suitable<B: Blocks>(src: &mut Budgeted<'_, B>, body: &Body, p: [f64; 3]) -> bool {
    let hit = body_box(body, p, 0.0);
    let touch = body_box(body, p, TOUCH);
    let (lo, hi) = block_range(touch);
    for x in lo[0]..=hi[0] {
        for z in lo[2]..=hi[2] {
            for y in lo[1]..=hi[1] {
                let bp = [x, y, z];
                let cell = ([f64::from(x), f64::from(y), f64::from(z)], [f64::from(x) + 1.0, f64::from(y) + 1.0, f64::from(z) + 1.0]);
                let in_body = overlaps(hit, cell);
                let touched = overlaps(touch, cell);
                if !touched {
                    // The extra layer below: only its boxes that reach up into the body matter.
                    let shape = match src.shape(bp) {
                        Lookup::Unknown => continue,
                        Lookup::Shape(s) => s,
                    };
                    if shape.boxes.iter().any(|b| overlaps(hit, world_box(bp, b))) {
                        return false;
                    }
                    continue;
                }
                if in_body && !src.blocks.allowed(bp) {
                    return false;
                }
                let shape = match src.shape(bp) {
                    Lookup::Unknown => return false,
                    Lookup::Shape(s) => s,
                };
                if shape.hazard || shape.fluid == Fluid::Lava {
                    return false;
                }
                if shape.boxes.iter().any(|b| overlaps(hit, world_box(bp, b))) {
                    return false;
                }
            }
        }
    }
    if !body.needs_support {
        return true;
    }
    supported(src, body, p)
}

/// A collision top under the footprint within [`MAX_DROP`] of the feet, on a block that is not a
/// hazard.
fn supported<B: Blocks>(src: &mut Budgeted<'_, B>, body: &Body, p: [f64; 3]) -> bool {
    let (lo, hi) = body_box(body, p, 0.0);
    let x0 = floor_i(lo[0]);
    let x1 = floor_i(hi[0] - EPS);
    let z0 = floor_i(lo[2]);
    let z1 = floor_i(hi[2] - EPS);
    let y_top = floor_i(p[1] + EPS);
    let y_bottom = floor_i(p[1] - MAX_DROP).saturating_sub(1);
    let mut found = false;
    for x in x0..=x1 {
        for z in z0..=z1 {
            let mut y = y_top;
            while y >= y_bottom {
                let bp = [x, y, z];
                if let Lookup::Shape(s) = src.shape(bp) {
                    let top_hit = s.boxes.iter().any(|b| {
                        let (bmin, bmax) = world_box(bp, b);
                        let horizontal = bmin[0] < hi[0] - EPS && bmax[0] > lo[0] + EPS && bmin[2] < hi[2] - EPS && bmax[2] > lo[2] + EPS;
                        horizontal && bmax[1] <= p[1] + EPS && bmax[1] >= p[1] - MAX_DROP - EPS
                    });
                    if top_hit {
                        if s.hazard {
                            return false;
                        }
                        found = true;
                        break;
                    }
                    // Something in between that the feet would fall through is fine (air, water).
                }
                y -= 1;
            }
        }
    }
    found
}

/// The surfaces a body could stand on in column `(x, z)` between `y_lo` and `y_hi`: the tops of
/// collision boxes under the column centre's footprint, ascending.
fn surfaces<B: Blocks>(src: &mut Budgeted<'_, B>, body: &Body, x: i32, z: i32, y_lo: i32, y_hi: i32) -> Vec<f64> {
    let cx = f64::from(x) + 0.5;
    let cz = f64::from(z) + 0.5;
    let hw = body.half_width;
    let mut tops: Vec<f64> = Vec::new();
    for y in y_lo..=y_hi {
        let bp = [x, y, z];
        if let Lookup::Shape(s) = src.shape(bp) {
            for b in &s.boxes {
                let (bmin, bmax) = world_box(bp, b);
                if bmin[0] < cx + hw - EPS && bmax[0] > cx - hw + EPS && bmin[2] < cz + hw - EPS && bmax[2] > cz - hw + EPS {
                    tops.push(bmax[1]);
                }
            }
        }
    }
    tops.sort_by(f64::total_cmp);
    tops.dedup_by(|a, b| (*a - *b).abs() < EPS);
    tops
}

/// Candidate ordering key: metric, higher feet first, ring distance, angle.
#[derive(Copy, Clone, Debug)]
struct Key {
    metric: f64,
    feet: f64,
    flat: i64,
    angle: f64,
}

fn better(a: &Key, b: &Key) -> bool {
    match a.metric.total_cmp(&b.metric) {
        Ordering::Less => return true,
        Ordering::Greater => return false,
        Ordering::Equal => {}
    }
    match b.feet.total_cmp(&a.feet) {
        Ordering::Less => return true,
        Ordering::Greater => return false,
        Ordering::Equal => {}
    }
    match a.flat.cmp(&b.flat) {
        Ordering::Less => return true,
        Ordering::Greater => return false,
        Ordering::Equal => {}
    }
    a.angle.total_cmp(&b.angle) == Ordering::Less
}

/// The columns of Chebyshev ring `r` around the origin.
fn ring(r: i32) -> Vec<(i32, i32)> {
    if r == 0 {
        return vec![(0, 0)];
    }
    let mut out = Vec::with_capacity(usize::try_from(r).unwrap_or(0).saturating_mul(8));
    for d in -r..=r {
        out.push((d, -r));
        out.push((d, r));
    }
    for d in (-r + 1)..r {
        out.push((-r, d));
        out.push((r, d));
    }
    out
}

/// Finds where `body` may arrive near `intended` (feet position) within `bounds` (see the module
/// docs).
pub fn find<B: Blocks>(blocks: &mut B, body: &Body, intended: [f64; 3], bounds: Bounds, budget: u32) -> Found {
    let mut src = Budgeted {
        blocks,
        left: budget,
        exhausted: false,
        memo: HashMap::new(),
    };
    if intended.iter().all(|v| v.is_finite()) && suitable(&mut src, body, intended) {
        return Found::Intended;
    }
    if !intended.iter().all(|v| v.is_finite()) {
        return Found::Nothing { exhausted: false };
    }
    let sx = floor_i(intended[0]);
    let sz = floor_i(intended[2]);
    let max_r = [
        sx.saturating_sub(bounds.min[0]),
        bounds.max[0].saturating_sub(sx),
        sz.saturating_sub(bounds.min[2]),
        bounds.max[2].saturating_sub(sz),
    ]
    .into_iter()
    .max()
    .unwrap_or(0)
    .max(0);
    let mut best: Option<(Key, [f64; 3])> = None;
    for r in 0..=max_r {
        if let Some((k, _)) = &best
            && f64::from(r) * f64::from(r) > k.metric
        {
            break;
        }
        for (dx, dz) in ring(r) {
            let x = sx.saturating_add(dx);
            let z = sz.saturating_add(dz);
            if x < bounds.min[0] || x > bounds.max[0] || z < bounds.min[2] || z > bounds.max[2] {
                continue;
            }
            let flat = i64::from(dx) * i64::from(dx) + i64::from(dz) * i64::from(dz);
            if let Some((k, _)) = &best
                && flat as f64 > k.metric
            {
                continue;
            }
            // The floor below the bounds (a jar's barrier floor) is a surface too.
            let tops = surfaces(&mut src, body, x, z, bounds.min[1].saturating_sub(1), bounds.max[1]);
            for top in tops {
                let feet = top + LIFT;
                if feet < f64::from(bounds.min[1]) - EPS || feet + body.height > f64::from(bounds.max[1]) + 1.0 + EPS {
                    continue;
                }
                let dy = feet - intended[1];
                let key = Key {
                    metric: flat as f64 + dy * dy,
                    feet,
                    flat,
                    angle: f64::from(dz).atan2(f64::from(dx)).rem_euclid(std::f64::consts::TAU),
                };
                if best.as_ref().is_some_and(|(b, _)| !better(&key, b)) {
                    continue;
                }
                let p = [f64::from(x) + 0.5, feet, f64::from(z) + 0.5];
                if suitable(&mut src, body, p) {
                    best = Some((key, p));
                }
            }
            if src.exhausted {
                break;
            }
        }
        if src.exhausted {
            break;
        }
    }
    match best {
        Some((_, p)) => Found::At(p),
        None => Found::Nothing { exhausted: src.exhausted },
    }
}

/// Bounds of a search outside around `intended` (see [`OUTSIDE_RADIUS`]).
#[must_use]
pub fn outside_bounds(intended: [f64; 3]) -> Bounds {
    let x = floor_i(intended[0]);
    let y = floor_i(intended[1]);
    let z = floor_i(intended[2]);
    Bounds {
        min: [x.saturating_sub(OUTSIDE_RADIUS), y.saturating_sub(OUTSIDE_DOWN), z.saturating_sub(OUTSIDE_RADIUS)],
        max: [x.saturating_add(OUTSIDE_RADIUS), y.saturating_add(OUTSIDE_UP), z.saturating_add(OUTSIDE_RADIUS)],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A room `[0, w) x [0, h) x [0, d)` with a barrier floor at y = -1 and walls around.
    struct Room {
        w: i32,
        h: i32,
        d: i32,
        blocks: HashMap<[i32; 3], Arc<BlockShape>>,
        unknown: Vec<[i32; 3]>,
        reads: u32,
    }

    impl Room {
        fn new(w: i32, h: i32, d: i32) -> Self {
            Self {
                w,
                h,
                d,
                blocks: HashMap::new(),
                unknown: Vec::new(),
                reads: 0,
            }
        }
        fn put(&mut self, p: [i32; 3], s: BlockShape) {
            self.blocks.insert(p, Arc::new(s));
        }
        fn fill(&mut self, lo: [i32; 3], hi: [i32; 3], s: &BlockShape) {
            for x in lo[0]..=hi[0] {
                for y in lo[1]..=hi[1] {
                    for z in lo[2]..=hi[2] {
                        self.put([x, y, z], s.clone());
                    }
                }
            }
        }
        fn bounds(&self) -> Bounds {
            Bounds {
                min: [0, 0, 0],
                max: [self.w - 1, self.h - 1, self.d - 1],
            }
        }
    }

    impl Blocks for Room {
        fn shape(&mut self, p: [i32; 3]) -> Lookup {
            self.reads += 1;
            if self.unknown.contains(&p) {
                return Lookup::Unknown;
            }
            if !self.allowed(p) {
                return Lookup::Shape(Arc::new(BlockShape::solid()));
            }
            Lookup::Shape(self.blocks.get(&p).cloned().unwrap_or_else(|| Arc::new(BlockShape::air())))
        }
        fn allowed(&self, p: [i32; 3]) -> bool {
            p[0] >= 0 && p[1] >= 0 && p[2] >= 0 && p[0] < self.w && p[1] < self.h && p[2] < self.d
        }
    }

    fn slab_bottom() -> BlockShape {
        BlockShape {
            boxes: vec![LocalBox::new([0.0; 3], [1.0, 0.5, 1.0])],
            ..BlockShape::default()
        }
    }

    fn water() -> BlockShape {
        BlockShape::from_state("minecraft:water", &[], vec![], true)
    }

    const P: Body = Body::PLAYER;

    #[test]
    fn a_free_intended_point_is_kept() {
        let mut room = Room::new(8, 8, 8);
        let b = room.bounds();
        assert_eq!(find(&mut room, &P, [4.0, 0.1, 1.5], b, INTERIOR_BUDGET), Found::Intended);
        // The barrier floor is the support; a point 2 blocks up in the air is not suitable.
        assert_ne!(find(&mut room, &P, [4.5, 2.5, 4.5], b, INTERIOR_BUDGET), Found::Intended);
    }

    #[test]
    fn a_filled_point_moves_on_top_of_the_build_or_next_to_it() {
        // A one-block stone layer over the whole floor: the player stands on it, same column.
        let mut room = Room::new(8, 8, 8);
        room.fill([0, 0, 0], [7, 0, 7], &BlockShape::solid());
        let b = room.bounds();
        assert_eq!(find(&mut room, &P, [4.5, 0.1, 1.5], b, INTERIOR_BUDGET), Found::At([4.5, 1.01, 1.5]));
        // One stone block at the point (2 high): the next column on the same level wins
        // (metric 1 + 0 against 0 + 2.9²).
        let mut room = Room::new(8, 8, 8);
        room.fill([4, 0, 1], [4, 1, 1], &BlockShape::solid());
        let b = room.bounds();
        match find(&mut room, &P, [4.5, 0.1, 1.5], b, INTERIOR_BUDGET) {
            Found::At(p) => {
                assert!((p[1] - 0.01).abs() < 1e-9, "{p:?}");
                let d = (p[0] - 4.5).abs() + (p[2] - 1.5).abs();
                assert!((d - 1.0).abs() < 1e-9, "{p:?}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_search_is_deterministic_and_nearest_first() {
        let mut room = Room::new(9, 4, 9);
        // Everything solid but two free columns: one at distance 2, one at distance 3.
        room.fill([0, 0, 0], [8, 3, 8], &BlockShape::solid());
        for y in 0..4 {
            room.blocks.remove(&[6, y, 4]);
            room.blocks.remove(&[4, y, 7]);
        }
        let b = room.bounds();
        let a = find(&mut room, &P, [4.5, 0.1, 4.5], b, INTERIOR_BUDGET);
        let again = find(&mut room, &P, [4.5, 0.1, 4.5], b, INTERIOR_BUDGET);
        assert_eq!(a, again);
        assert_eq!(a, Found::At([6.5, 0.01, 4.5]));
    }

    #[test]
    fn only_a_single_free_column() {
        let mut room = Room::new(8, 6, 8);
        room.fill([0, 0, 0], [7, 5, 7], &BlockShape::solid());
        for y in 0..6 {
            room.blocks.remove(&[0, y, 7]);
        }
        let b = room.bounds();
        assert_eq!(find(&mut room, &P, [4.0, 0.1, 1.5], b, INTERIOR_BUDGET), Found::At([0.5, 0.01, 7.5]));
    }

    #[test]
    fn a_free_spot_only_above_or_only_below() {
        // Solid room with an air pocket 2 high at y = 4..5 in the start column: only above.
        let mut room = Room::new(5, 8, 5);
        room.fill([0, 0, 0], [4, 7, 4], &BlockShape::solid());
        room.blocks.remove(&[2, 4, 2]);
        room.blocks.remove(&[2, 5, 2]);
        let b = room.bounds();
        assert_eq!(find(&mut room, &P, [2.5, 0.1, 2.5], b, INTERIOR_BUDGET), Found::At([2.5, 4.01, 2.5]));
        // Intended high up in stone, the pocket below at y = 1..2.
        let mut room = Room::new(5, 8, 5);
        room.fill([0, 0, 0], [4, 7, 4], &BlockShape::solid());
        room.blocks.remove(&[2, 1, 2]);
        room.blocks.remove(&[2, 2, 2]);
        let b = room.bounds();
        assert_eq!(find(&mut room, &P, [2.5, 6.1, 2.5], b, INTERIOR_BUDGET), Found::At([2.5, 1.01, 2.5]));
    }

    #[test]
    fn a_room_full_of_water_is_entered_in_water() {
        let mut room = Room::new(6, 6, 6);
        room.fill([0, 0, 0], [5, 5, 5], &water());
        let b = room.bounds();
        assert_eq!(find(&mut room, &P, [3.0, 0.1, 1.5], b, INTERIOR_BUDGET), Found::Intended);
        // Lava is never an arrival.
        let mut room = Room::new(3, 3, 3);
        room.fill([0, 0, 0], [2, 2, 2], &BlockShape::from_state("lava", &[], vec![], true));
        let b = room.bounds();
        assert_eq!(find(&mut room, &P, [1.5, 0.1, 1.5], b, INTERIOR_BUDGET), Found::Nothing { exhausted: false });
    }

    #[test]
    fn a_one_block_crawl_space_is_refused() {
        let mut room = Room::new(5, 4, 5);
        // Stone everywhere above y = 0 (one free layer at y = 0).
        room.fill([0, 1, 0], [4, 3, 4], &BlockShape::solid());
        let b = room.bounds();
        assert_eq!(find(&mut room, &P, [2.5, 0.1, 2.5], b, INTERIOR_BUDGET), Found::Nothing { exhausted: false });
        // Two free layers: fits.
        let mut room = Room::new(5, 4, 5);
        room.fill([0, 2, 0], [4, 3, 4], &BlockShape::solid());
        let b = room.bounds();
        assert_eq!(find(&mut room, &P, [2.5, 0.1, 2.5], b, INTERIOR_BUDGET), Found::Intended);
    }

    #[test]
    fn a_slab_floor_is_stood_on() {
        let mut room = Room::new(5, 5, 5);
        room.fill([0, 0, 0], [4, 0, 4], &slab_bottom());
        let b = room.bounds();
        assert_eq!(find(&mut room, &P, [2.5, 0.1, 2.5], b, INTERIOR_BUDGET), Found::At([2.5, 0.51, 2.5]));
        // A fence (1.5 high) at the point: next to it, not on top (metric 1 against 1.41²).
        let mut room = Room::new(5, 5, 5);
        room.put(
            [2, 0, 2],
            BlockShape {
                boxes: vec![LocalBox::new([0.375, 0.0, 0.375], [0.625, 1.5, 0.625])],
                ..BlockShape::default()
            },
        );
        let b = room.bounds();
        match find(&mut room, &P, [2.5, 0.1, 2.5], b, INTERIOR_BUDGET) {
            Found::At(p) => assert!((p[1] - 0.01).abs() < 1e-9 && ((p[0] - 2.5).abs() + (p[2] - 2.5).abs() - 1.0).abs() < 1e-9, "{p:?}"),
            other => panic!("{other:?}"),
        }
        // A carpet: kept (the carpet top is 1/16, the drop is fine, the body sits on it).
        let mut room = Room::new(5, 5, 5);
        room.put(
            [2, 0, 2],
            BlockShape {
                boxes: vec![LocalBox::new([0.0; 3], [1.0, 0.0625, 1.0])],
                ..BlockShape::default()
            },
        );
        let b = room.bounds();
        match find(&mut room, &P, [2.5, 0.1, 2.5], b, INTERIOR_BUDGET) {
            Found::Intended => {}
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn hazards_are_avoided_and_the_list_is_small() {
        for (name, props) in [
            ("minecraft:lava", vec![]),
            ("fire", vec![]),
            ("soul_fire", vec![]),
            ("magma_block", vec![]),
            ("cactus", vec![]),
            ("sweet_berry_bush", vec![]),
            ("powder_snow", vec![]),
            ("wither_rose", vec![]),
            ("nether_portal", vec![]),
            ("campfire", vec![("lit".to_owned(), "true".to_owned())]),
        ] {
            assert!(hazard_block(name, &props), "{name}");
        }
        assert!(!hazard_block("campfire", &[("lit".to_owned(), "false".to_owned())]));
        for name in ["stone", "water", "oak_slab", "white_carpet", "snow", "oak_fence", "glass"] {
            assert!(!hazard_block(name, &[]), "{name}");
        }
        // Magma as the floor under the point: moved off it.
        let mut room = Room::new(5, 5, 5);
        room.put([2, 0, 2], BlockShape::from_state("magma_block", &[], vec![LocalBox::full()], false));
        let b = room.bounds();
        match find(&mut room, &P, [2.5, 1.01, 2.5], b, INTERIOR_BUDGET) {
            Found::At(p) => assert!((p[1] - 0.01).abs() < 1e-9, "{p:?}"),
            other => panic!("{other:?}"),
        }
        // A cactus next to the point: the box touching it is refused, one further is fine.
        let mut room = Room::new(5, 5, 5);
        room.put([3, 0, 2], BlockShape::from_state("cactus", &[], vec![LocalBox::new([0.0625, 0.0, 0.0625], [0.9375, 1.0, 0.9375])], false));
        let b = room.bounds();
        assert_ne!(find(&mut room, &P, [2.75, 0.1, 2.5], b, INTERIOR_BUDGET), Found::Intended);
    }

    #[test]
    fn unknown_blocks_and_the_room_bounds_are_respected() {
        let mut room = Room::new(4, 4, 4);
        room.unknown.push([1, 0, 1]);
        room.unknown.push([1, 1, 1]);
        let b = room.bounds();
        assert_ne!(find(&mut room, &P, [1.5, 0.1, 1.5], b, INTERIOR_BUDGET), Found::Intended);
        // Never outside the room: a room of solid blocks has nothing, not a spot beyond the wall.
        let mut room = Room::new(4, 4, 4);
        room.fill([0, 0, 0], [3, 3, 3], &BlockShape::solid());
        let b = room.bounds();
        assert_eq!(find(&mut room, &P, [1.5, 0.1, 1.5], b, INTERIOR_BUDGET), Found::Nothing { exhausted: false });
    }

    #[test]
    fn the_budget_bounds_a_fully_solid_large_room() {
        let mut room = Room::new(144, 16, 144);
        room.fill([0, 0, 0], [143, 15, 143], &BlockShape::solid());
        let b = room.bounds();
        let found = find(&mut room, &P, [72.5, 0.1, 1.5], b, INTERIOR_BUDGET);
        assert_eq!(found, Found::Nothing { exhausted: true });
        assert!(room.reads <= INTERIOR_BUDGET, "{}", room.reads);
        // A free spot within reach is still found when the room is large.
        room.blocks.remove(&[74, 0, 3]);
        room.blocks.remove(&[74, 1, 3]);
        room.reads = 0;
        assert_eq!(find(&mut room, &P, [72.5, 0.1, 1.5], b, INTERIOR_BUDGET), Found::At([74.5, 0.01, 3.5]));
    }

    #[test]
    fn items_need_no_support_and_a_smaller_box() {
        let item = Body {
            half_width: 0.125,
            height: 0.25,
            needs_support: false,
        };
        let mut room = Room::new(4, 4, 4);
        room.fill([0, 0, 0], [3, 0, 3], &BlockShape::solid());
        let b = room.bounds();
        // Inside the stone layer: lifted onto it.
        assert_eq!(find(&mut room, &item, [1.5, 0.4, 1.5], b, INTERIOR_BUDGET), Found::At([1.5, 1.01, 1.5]));
        assert_eq!(find(&mut room, &item, [1.5, 2.4, 1.5], b, INTERIOR_BUDGET), Found::Intended);
    }

    #[test]
    fn outside_bounds_are_a_small_box_around_the_point() {
        let b = outside_bounds([10.5, 64.2, -3.5]);
        assert_eq!(b.min, [7, 61, -7]);
        assert_eq!(b.max, [13, 67, -1]);
    }
}
