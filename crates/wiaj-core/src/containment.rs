//! The one containment model of the plugin (plan 14 A1).
//!
//! Jars and players live inside each other: a jar is carried by a player or placed in the world
//! (possibly inside another jar's interior), and a player's body is in the outside world or in a
//! jar's zone. This module is the single description of that structure. Voice routing
//! ([`crate::voice_routes`]), the jar-into-jar cycle check, the exit destinations and the
//! previews all ask it, so a containment **loop** is handled the same way everywhere.
//!
//! # Graph
//!
//! The nodes are jars and player *bodies*. Every node has **at most one parent**, so the structure
//! is a functional graph: a cycle can only be a plain ring, never a tangle.
//!
//! * `Player -> Jar`: the body of the player is in that jar's zone.
//! * `Jar -> Player`: the jar item is in that player's inventory.
//! * `Jar -> Jar`: the jar is placed at a block inside the other jar's interior.
//! * no parent: the player is outside, or the jar is placed outside / has no usable holder.
//!
//! A holder is only ever a **player inventory** or a **placed block**. A jar in an ender chest, a
//! dropped item entity, a container or at an unknown place has no holder ([`JarHolder::None`]):
//! nobody is physically with it.
//!
//! # Bodies of spectators
//!
//! A spectator's *camera* is wherever the host put it; the *body* is what the plugin recorded.
//! The builder takes the body of a `FOLLOW_CARRIER` spectator from its recovery record (inside the
//! jar) and the body of an `INSPECT_JAR` spectator from the stand-in position (outside), never
//! from the interior session: the inspector has a pending session in the inspected jar although
//! the body stays outside. That is what keeps `inspecting J` from looking like `J inside J`.
//!
//! All walks are bounded and loop-cut: they never yield a node twice and never take more than
//! [`MAX_STEPS`] steps.

use std::collections::{BTreeMap, BTreeSet};

use crate::ids::{JarId, PlayerId};
use crate::item_track::would_cycle;

/// Longest outward walk of [`Containment::outward_chain`] in steps (a step is one parent link;
/// jar and player nodes alternate, so this is four carrier / placement levels).
pub const MAX_STEPS: usize = 8;

/// Longest chain the jar-into-jar cycle check follows before it gives up and refuses.
pub const CYCLE_WALK_LIMIT: usize = 64;

/// A node of the containment graph.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Node {
    /// A jar (its zone, its item or its block).
    Jar(JarId),
    /// A player body.
    Player(PlayerId),
}

/// Where a jar is, as far as containment is concerned.
#[derive(Clone, Debug, PartialEq)]
pub enum JarHolder {
    /// Nobody is with the jar: dropped, in a container or an ender chest, unknown, or its carrier
    /// is offline.
    None,
    /// In the inventory of this player.
    Player(PlayerId),
    /// A block of the world.
    Placed(Placement),
}

/// A placed jar.
#[derive(Clone, Debug, PartialEq)]
pub struct Placement {
    /// World key of the block.
    pub world: String,
    /// Centre of the jar's glass (top centre of its origin block).
    pub pos: [f64; 3],
    /// The jar zone the block lies in (the world is the interior world), or `None` outside.
    pub zone: Option<JarId>,
}

/// Kind of plugin-driven spectator session a body belongs to.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SpectatorBody {
    /// `FOLLOW_CARRIER`: the body stays inside the jar, the camera is on the carrier.
    Follow,
    /// `INSPECT_JAR`: the body stays outside, the camera flies inside the jar.
    Inspect,
}

/// Where a spectator's body is (a fixed point: nothing moves it).
#[derive(Clone, Debug, PartialEq)]
pub struct FixedBody {
    /// World key.
    pub world: String,
    /// Block position of the body's feet.
    pub pos: [f64; 3],
    /// Which kind of session this is.
    pub kind: SpectatorBody,
}

/// A player body.
#[derive(Clone, Debug, PartialEq)]
pub struct Body {
    /// The jar zone the body is in, `None` outside.
    pub zone: Option<JarId>,
    /// Online players only take part in voice routing.
    pub online: bool,
    /// Present for spectators of the plugin: where the body really is.
    pub fixed: Option<FixedBody>,
}

impl Body {
    /// A normal player in `zone`.
    #[must_use]
    pub const fn normal(zone: Option<JarId>) -> Self {
        Self {
            zone,
            online: true,
            fixed: None,
        }
    }
}

/// What the model knows about a jar's zone.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct ZoneInfo {
    /// Y of the ceiling (top of the interior), for the "from above" rendering.
    pub ceiling_y: f64,
}

/// What [`Containment::exit_target`] says about leaving a jar through its holder.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ExitTarget {
    /// The holder is in the real world (or the jar has no holder: the caller uses its fallback).
    Outside,
    /// The holder is inside another jar (nested): the exit lands there.
    Inside(JarId),
    /// The jar is part of a ring: its holder chain leads back to the jar. Leaving is refused so
    /// the player is never put back inside the jar they are leaving.
    Ring,
}

/// A change counter that is ignored by `==` (so structs that hold one keep their equality), used
/// to notice that the topology may have changed without comparing it.
#[derive(Copy, Clone, Debug, Default)]
pub struct Revision(u64);

impl Revision {
    /// Counts one change.
    pub fn bump(&mut self) {
        self.0 = self.0.wrapping_add(1);
    }

    /// The current value.
    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl PartialEq for Revision {
    fn eq(&self, _other: &Self) -> bool {
        true
    }
}

/// The containment graph. Built from plain data; every query is pure.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Containment {
    bodies: BTreeMap<PlayerId, Body>,
    holders: BTreeMap<JarId, JarHolder>,
    zones: BTreeMap<JarId, ZoneInfo>,
}

impl Containment {
    /// An empty model.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds (or replaces) a jar with its zone data and holder.
    pub fn set_jar(&mut self, jar: JarId, info: ZoneInfo, holder: JarHolder) {
        self.zones.insert(jar, info);
        self.holders.insert(jar, holder);
    }

    /// Adds (or replaces) a holder without zone data (tests, cycle checks).
    pub fn set_holder(&mut self, jar: JarId, holder: JarHolder) {
        self.holders.insert(jar, holder);
    }

    /// Adds (or replaces) a player body.
    pub fn set_body(&mut self, player: PlayerId, body: Body) {
        self.bodies.insert(player, body);
    }

    /// Number of jars.
    #[must_use]
    pub fn jar_count(&self) -> usize {
        self.holders.len().max(self.zones.len())
    }

    /// Whether the model contains nothing at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bodies.is_empty() && self.holders.is_empty()
    }

    /// The body of `player`.
    #[must_use]
    pub fn body(&self, player: PlayerId) -> Option<&Body> {
        self.bodies.get(&player)
    }

    /// All bodies, ordered by player id.
    pub fn bodies(&self) -> impl Iterator<Item = (PlayerId, &Body)> {
        self.bodies.iter().map(|(&p, b)| (p, b))
    }

    /// The holder of `jar` ([`JarHolder::None`] for a jar the model does not know).
    #[must_use]
    pub fn holder(&self, jar: JarId) -> &JarHolder {
        self.holders.get(&jar).unwrap_or(&JarHolder::None)
    }

    /// Zone data of `jar`.
    #[must_use]
    pub fn zone_info(&self, jar: JarId) -> Option<ZoneInfo> {
        self.zones.get(&jar).copied()
    }

    /// Every jar the model knows, ordered by id.
    pub fn jars(&self) -> impl Iterator<Item = JarId> + '_ {
        let mut ids: BTreeSet<JarId> = self.holders.keys().copied().collect();
        ids.extend(self.zones.keys().copied());
        ids.into_iter()
    }

    /// The unique parent of `node` (the single outgoing edge), `None` when it has none.
    ///
    /// A self-parent (`Jar(J) -> Jar(J)`, a jar placed inside itself) is returned as it is;
    /// the walks cut it.
    #[must_use]
    pub fn parent_of(&self, node: Node) -> Option<Node> {
        match node {
            Node::Jar(jar) => match self.holders.get(&jar)? {
                JarHolder::None => None,
                JarHolder::Player(p) => Some(Node::Player(*p)),
                JarHolder::Placed(placement) => placement.zone.map(Node::Jar),
            },
            Node::Player(p) => self.bodies.get(&p)?.zone.map(Node::Jar),
        }
    }

    /// The jar whose zone contains `jar`'s item or block: the zone of its holder (a carrier's
    /// body zone, or the zone of the placed block). `None` when the holder is outside or absent.
    #[must_use]
    pub fn enclosing_jar(&self, jar: JarId) -> Option<JarId> {
        match self.parent_of(Node::Jar(jar))? {
            Node::Jar(k) => Some(k),
            Node::Player(p) => self.bodies.get(&p)?.zone,
        }
    }

    /// The chain of parents above `from`: its parent, that node's parent, and so on. It stops at
    /// a node without a parent, after [`MAX_STEPS`] steps, and **before** a node that was
    /// already visited (including `from` itself): a ring is cut at the point where it would
    /// repeat. Never yields a node twice.
    #[must_use]
    pub fn outward_chain(&self, from: Node) -> Vec<Node> {
        let mut out = Vec::new();
        let mut visited = vec![from];
        let mut cur = from;
        while out.len() < MAX_STEPS {
            let Some(next) = self.parent_of(cur) else {
                break;
            };
            if visited.contains(&next) {
                break;
            }
            visited.push(next);
            out.push(next);
            cur = next;
        }
        out
    }

    /// The jars above `start`: `[start, enclosing(start), enclosing(enclosing(start)), ..]`,
    /// without repeats and at most `max` entries. The chain a voice walk follows.
    #[must_use]
    pub fn jar_chain(&self, start: JarId, max: usize) -> Vec<JarId> {
        let mut out = vec![start];
        let mut cur = start;
        while out.len() < max {
            let Some(next) = self.enclosing_jar(cur) else {
                break;
            };
            if out.contains(&next) {
                break;
            }
            out.push(next);
            cur = next;
        }
        out
    }

    /// Whether the holder chain of `jar` leads back to `jar` (a ring, including a jar that
    /// contains itself). Bounded by [`CYCLE_WALK_LIMIT`].
    #[must_use]
    pub fn in_ring(&self, jar: JarId) -> bool {
        let mut cur = jar;
        for _ in 0..CYCLE_WALK_LIMIT {
            match self.enclosing_jar(cur) {
                None => return false,
                Some(next) if next == jar => return true,
                Some(next) => cur = next,
            }
        }
        false
    }

    /// Whether jar `inner` may **not** enter jar `outer`: not itself, not a jar `outer` lies in
    /// (transitively), and not into a ring (spec03 §B.4 step 2).
    #[must_use]
    pub fn would_cycle(&self, inner: JarId, outer: JarId) -> bool {
        would_cycle(inner, outer, |j| self.enclosing_jar(j))
    }

    /// Where leaving `jar` through its holder ends up.
    #[must_use]
    pub fn exit_target(&self, jar: JarId) -> ExitTarget {
        if self.in_ring(jar) {
            return ExitTarget::Ring;
        }
        match self.enclosing_jar(jar) {
            Some(k) => ExitTarget::Inside(k),
            None => ExitTarget::Outside,
        }
    }

    /// Jars in `player`'s inventory, ordered by id.
    #[must_use]
    pub fn carried_by(&self, player: PlayerId) -> Vec<JarId> {
        self.holders
            .iter()
            .filter(|(_, h)| matches!(h, JarHolder::Player(p) if *p == player))
            .map(|(&j, _)| j)
            .collect()
    }

    /// Jars placed at a block inside `zone`, ordered by id.
    #[must_use]
    pub fn placed_in(&self, zone: JarId) -> Vec<JarId> {
        self.holders
            .iter()
            .filter(|(_, h)| matches!(h, JarHolder::Placed(pl) if pl.zone == Some(zone)))
            .map(|(&j, _)| j)
            .collect()
    }

    /// Players whose body is in `zone`, ordered by id.
    #[must_use]
    pub fn occupants(&self, zone: JarId) -> Vec<PlayerId> {
        self.bodies
            .iter()
            .filter(|(_, b)| b.zone == Some(zone))
            .map(|(&p, _)| p)
            .collect()
    }

    /// Online players whose body is in `zone`, ordered by id.
    #[must_use]
    pub fn online_occupants(&self, zone: JarId) -> Vec<PlayerId> {
        self.bodies
            .iter()
            .filter(|(_, b)| b.online && b.zone == Some(zone))
            .map(|(&p, _)| p)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn j(n: u128) -> JarId {
        JarId::from_u128(n)
    }
    fn p(n: u128) -> PlayerId {
        PlayerId::from_u128(0x100 + n)
    }
    fn info() -> ZoneInfo {
        ZoneInfo { ceiling_y: 100.0 }
    }
    fn placed_in(zone: Option<JarId>) -> JarHolder {
        JarHolder::Placed(Placement {
            world: if zone.is_some() { "wij".into() } else { "world".into() },
            pos: [0.0, 70.0, 0.0],
            zone,
        })
    }

    #[test]
    fn parent_of_the_four_kinds() {
        let mut c = Containment::new();
        c.set_jar(j(1), info(), JarHolder::Player(p(1)));
        c.set_jar(j(2), info(), placed_in(Some(j(1))));
        c.set_jar(j(3), info(), placed_in(None));
        c.set_jar(j(4), info(), JarHolder::None);
        c.set_body(p(1), Body::normal(Some(j(2))));
        c.set_body(p(2), Body::normal(None));
        assert_eq!(c.parent_of(Node::Jar(j(1))), Some(Node::Player(p(1))));
        assert_eq!(c.parent_of(Node::Player(p(1))), Some(Node::Jar(j(2))));
        assert_eq!(c.parent_of(Node::Jar(j(2))), Some(Node::Jar(j(1))));
        assert_eq!(c.parent_of(Node::Jar(j(3))), None);
        assert_eq!(c.parent_of(Node::Jar(j(4))), None);
        assert_eq!(c.parent_of(Node::Player(p(2))), None);
        assert_eq!(c.parent_of(Node::Player(p(9))), None);
        // enclosing: jar 1 is carried by p1 whose body is in jar 2
        assert_eq!(c.enclosing_jar(j(1)), Some(j(2)));
        assert_eq!(c.enclosing_jar(j(2)), Some(j(1)));
        assert_eq!(c.enclosing_jar(j(3)), None);
        assert_eq!(c.enclosing_jar(j(4)), None);
        // jar 1 -> p1 -> jar 2 -> jar 1 is a ring
        assert!(c.in_ring(j(1)) && c.in_ring(j(2)));
        assert!(!c.in_ring(j(3)));
    }

    #[test]
    fn queries_carried_placed_occupants() {
        let mut c = Containment::new();
        c.set_jar(j(1), info(), JarHolder::Player(p(1)));
        c.set_jar(j(2), info(), JarHolder::Player(p(1)));
        c.set_jar(j(3), info(), placed_in(Some(j(1))));
        c.set_jar(j(4), info(), placed_in(Some(j(1))));
        c.set_jar(j(5), info(), JarHolder::None);
        c.set_body(p(1), Body::normal(None));
        c.set_body(p(2), Body::normal(Some(j(1))));
        let mut off = Body::normal(Some(j(1)));
        off.online = false;
        c.set_body(p(3), off);
        assert_eq!(c.carried_by(p(1)), vec![j(1), j(2)]);
        assert!(c.carried_by(p(2)).is_empty());
        assert_eq!(c.placed_in(j(1)), vec![j(3), j(4)]);
        assert!(c.placed_in(j(2)).is_empty());
        assert_eq!(c.occupants(j(1)), vec![p(2), p(3)]);
        assert_eq!(c.online_occupants(j(1)), vec![p(2)]);
        assert_eq!(c.jars().count(), 5);
    }

    #[test]
    fn jar_chain_cuts_rings_and_depth() {
        // A placed in B, B placed in C, C placed in A
        let mut c = Containment::new();
        c.set_jar(j(1), info(), placed_in(Some(j(2))));
        c.set_jar(j(2), info(), placed_in(Some(j(3))));
        c.set_jar(j(3), info(), placed_in(Some(j(1))));
        assert_eq!(c.jar_chain(j(1), 8), vec![j(1), j(2), j(3)]);
        assert_eq!(c.jar_chain(j(1), 2), vec![j(1), j(2)]);
        assert!(c.in_ring(j(1)) && c.in_ring(j(2)) && c.in_ring(j(3)));
        assert_eq!(c.exit_target(j(2)), ExitTarget::Ring);
        // a tail that leads into the ring is not part of it
        c.set_jar(j(9), info(), placed_in(Some(j(1))));
        assert!(!c.in_ring(j(9)));
        assert_eq!(c.exit_target(j(9)), ExitTarget::Inside(j(1)));
        assert_eq!(c.jar_chain(j(9), 8), vec![j(9), j(1), j(2), j(3)]);
    }

    #[test]
    fn exit_targets() {
        let mut c = Containment::new();
        c.set_jar(j(1), info(), placed_in(None));
        c.set_jar(j(2), info(), JarHolder::Player(p(1)));
        c.set_jar(j(3), info(), JarHolder::None);
        c.set_jar(j(4), info(), JarHolder::Player(p(2)));
        c.set_body(p(1), Body::normal(None));
        c.set_body(p(2), Body::normal(Some(j(5))));
        c.set_jar(j(5), info(), JarHolder::None);
        assert_eq!(c.exit_target(j(1)), ExitTarget::Outside);
        assert_eq!(c.exit_target(j(2)), ExitTarget::Outside);
        assert_eq!(c.exit_target(j(3)), ExitTarget::Outside);
        assert_eq!(c.exit_target(j(4)), ExitTarget::Inside(j(5)));
    }

    // -- the eight loop cases of the research (§2f "Loop test cases") ------------------------

    /// Loop case 1: A placed inside B, B placed inside A. The walks cut at the repeat.
    #[test]
    fn loop_case_1_two_jars_placed_in_each_other() {
        let mut c = Containment::new();
        c.set_jar(j(1), info(), placed_in(Some(j(2))));
        c.set_jar(j(2), info(), placed_in(Some(j(1))));
        assert_eq!(c.outward_chain(Node::Jar(j(1))), vec![Node::Jar(j(2))]);
        assert_eq!(c.outward_chain(Node::Jar(j(2))), vec![Node::Jar(j(1))]);
        assert!(c.would_cycle(j(1), j(2)) && c.would_cycle(j(2), j(1)));
        assert_eq!(c.exit_target(j(1)), ExitTarget::Ring);
    }

    /// Loop case 2: J carried by P, with P standing inside J.
    #[test]
    fn loop_case_2_carrier_inside_the_carried_jar() {
        let mut c = Containment::new();
        c.set_jar(j(1), info(), JarHolder::Player(p(1)));
        c.set_body(p(1), Body::normal(Some(j(1))));
        assert_eq!(c.enclosing_jar(j(1)), Some(j(1)));
        assert_eq!(c.outward_chain(Node::Jar(j(1))), vec![Node::Player(p(1))]);
        assert_eq!(c.outward_chain(Node::Player(p(1))), vec![Node::Jar(j(1))]);
        assert!(c.in_ring(j(1)));
        assert_eq!(c.exit_target(j(1)), ExitTarget::Ring);
        assert!(c.would_cycle(j(1), j(1)));
        assert!(c.would_cycle(j(7), j(1)), "nothing may enter a self-containing jar");
    }

    /// Loop case 3: a ring A -> B -> C -> A by placement.
    #[test]
    fn loop_case_3_ring_of_three() {
        let mut c = Containment::new();
        c.set_jar(j(1), info(), placed_in(Some(j(2))));
        c.set_jar(j(2), info(), placed_in(Some(j(3))));
        c.set_jar(j(3), info(), placed_in(Some(j(1))));
        assert_eq!(
            c.outward_chain(Node::Jar(j(1))),
            vec![Node::Jar(j(2)), Node::Jar(j(3))]
        );
        for jar in [j(1), j(2), j(3)] {
            assert!(c.in_ring(jar));
            assert_eq!(c.exit_target(jar), ExitTarget::Ring);
        }
    }

    /// Loop case 4: a chain of ten nested jars stops at the step bound.
    #[test]
    fn loop_case_4_depth_guard() {
        let mut c = Containment::new();
        for n in 1..=10u128 {
            let zone = if n < 10 { Some(j(n + 1)) } else { None };
            c.set_jar(j(n), info(), placed_in(zone));
        }
        let chain = c.outward_chain(Node::Jar(j(1)));
        assert_eq!(chain.len(), MAX_STEPS);
        assert_eq!(chain.first(), Some(&Node::Jar(j(2))));
        assert_eq!(c.jar_chain(j(1), 8).len(), 8);
        assert_eq!(c.jar_chain(j(1), 64).len(), 10);
        assert!(!c.in_ring(j(1)));
    }

    /// Loop case 5: two jars carried by the same player are siblings, not nested.
    #[test]
    fn loop_case_5_siblings() {
        let mut c = Containment::new();
        c.set_jar(j(1), info(), JarHolder::Player(p(1)));
        c.set_jar(j(2), info(), JarHolder::Player(p(1)));
        c.set_body(p(1), Body::normal(None));
        assert_eq!(c.enclosing_jar(j(1)), None);
        assert_eq!(c.enclosing_jar(j(2)), None);
        assert!(!c.would_cycle(j(1), j(2)) && !c.would_cycle(j(2), j(1)));
    }

    /// Loop case 6: FOLLOW spectator: body in J, camera on the carrier. The carried jar K of the
    /// spectator is attributed to the body's jar (plan 14 D1 b).
    #[test]
    fn loop_case_6_follow_spectator_body_is_inside() {
        let mut c = Containment::new();
        c.set_jar(j(1), info(), JarHolder::Player(p(1))); // J carried by P
        c.set_jar(j(2), info(), JarHolder::Player(p(2))); // K carried by the spectator
        c.set_body(p(1), Body::normal(None));
        c.set_body(
            p(2),
            Body {
                zone: Some(j(1)),
                online: true,
                fixed: Some(FixedBody {
                    world: "wij".into(),
                    pos: [1.0, 2.0, 3.0],
                    kind: SpectatorBody::Follow,
                }),
            },
        );
        assert_eq!(c.enclosing_jar(j(2)), Some(j(1)), "K is in J through the body");
        assert!(c.would_cycle(j(1), j(2)), "J may not enter K: K lies inside J");
        assert!(!c.would_cycle(j(2), j(1)), "K may still enter J: nothing contains K");
    }

    /// Loop case 7: INSPECT spectator: holds J, body outside. J is not inside itself and
    /// jars may still enter J (plan 14 D1 a).
    #[test]
    fn loop_case_7_inspector_holds_the_jar_from_outside() {
        let mut c = Containment::new();
        c.set_jar(j(1), info(), JarHolder::Player(p(1)));
        c.set_jar(j(2), info(), JarHolder::Player(p(2)));
        c.set_body(
            p(1),
            Body {
                zone: None,
                online: true,
                fixed: Some(FixedBody {
                    world: "world".into(),
                    pos: [5.0, 64.0, 5.0],
                    kind: SpectatorBody::Inspect,
                }),
            },
        );
        c.set_body(p(2), Body::normal(None));
        assert_eq!(c.enclosing_jar(j(1)), None);
        assert!(!c.in_ring(j(1)));
        assert!(!c.would_cycle(j(2), j(1)), "another jar may enter the inspected jar");
        assert!(c.would_cycle(j(1), j(1)));
    }

    /// Loop case 8: a jar in an ender chest / dropped / in a container has no holder.
    #[test]
    fn loop_case_8_unreachable_holders_have_no_parent() {
        let mut c = Containment::new();
        c.set_jar(j(1), info(), JarHolder::None);
        assert!(c.outward_chain(Node::Jar(j(1))).is_empty());
        assert_eq!(c.exit_target(j(1)), ExitTarget::Outside);
        assert!(c.carried_by(p(1)).is_empty());
    }

    // -- properties ---------------------------------------------------------------------------

    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            self.0 >> 33
        }
        fn below(&mut self, n: u64) -> u64 {
            self.next() % n.max(1)
        }
    }

    /// Fixed-seed fuzz: 2 000 random graphs (rings, self-loops, offline holders): every walk
    /// terminates within [`MAX_STEPS`] steps, never yields a node twice and never yields its
    /// start; every node has at most one parent.
    #[test]
    fn fuzz_walks_terminate_and_never_repeat() {
        let mut rng = Lcg(0xC0FFEE);
        for _ in 0..2000 {
            let jars = 1 + rng.below(8) as u128;
            let players = 1 + rng.below(4) as u128;
            let mut c = Containment::new();
            for n in 1..=jars {
                let holder = match rng.below(4) {
                    0 => JarHolder::None,
                    1 => JarHolder::Player(p(1 + u128::from(rng.below(players as u64)))),
                    2 => placed_in(Some(j(1 + u128::from(rng.below(jars as u64))))),
                    _ => placed_in(None),
                };
                c.set_jar(j(n), info(), holder);
            }
            for n in 1..=players {
                let zone = if rng.below(2) == 0 {
                    None
                } else {
                    Some(j(1 + u128::from(rng.below(jars as u64))))
                };
                c.set_body(p(n), Body::normal(zone));
            }
            let mut starts: Vec<Node> = (1..=jars).map(|n| Node::Jar(j(n))).collect();
            starts.extend((1..=players).map(|n| Node::Player(p(n))));
            for start in starts {
                let chain = c.outward_chain(start);
                assert!(chain.len() <= MAX_STEPS);
                let mut seen = BTreeSet::new();
                for node in &chain {
                    assert!(seen.insert(*node), "node yielded twice");
                    assert_ne!(*node, start, "start yielded");
                }
                // functional graph: parent_of is a function (deterministic, one value)
                assert_eq!(c.parent_of(start), c.parent_of(start));
                // each link of the chain is the parent of the previous one
                let mut prev = start;
                for node in &chain {
                    assert_eq!(c.parent_of(prev), Some(*node));
                    prev = *node;
                }
            }
            for n in 1..=jars {
                let chain = c.jar_chain(j(n), 8);
                assert!(chain.len() <= 8);
                let set: BTreeSet<_> = chain.iter().collect();
                assert_eq!(set.len(), chain.len());
                let _ = c.in_ring(j(n));
                let _ = c.exit_target(j(n));
                for m in 1..=jars {
                    let _ = c.would_cycle(j(n), j(m));
                }
            }
        }
    }
}
