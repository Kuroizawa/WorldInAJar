//! Pure merge planner for inserting an item stack into a container (Plan 08 C1).
//!
//! The portal hoppers of spec03 §B.9 receive a stack through the container API. Vanilla
//! `addItem` first merges into equal, not-yet-full stacks and then fills empty slots; this
//! module plans exactly that without touching the host, so the rule is unit-tested and the glue
//! only has to apply the returned operations.

/// One slot of the target container as the planner sees it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SlotView {
    /// The slot holds no item.
    pub empty: bool,
    /// The slot holds the same item **and** equal data components as the incoming stack.
    pub matches: bool,
    /// Items currently in the slot.
    pub count: u32,
}

impl SlotView {
    /// An empty slot.
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            empty: true,
            matches: false,
            count: 0,
        }
    }

    /// A slot holding an equal stack of `count` items.
    #[must_use]
    pub const fn equal(count: u32) -> Self {
        Self {
            empty: false,
            matches: true,
            count,
        }
    }

    /// A slot holding a different stack.
    #[must_use]
    pub const fn other(count: u32) -> Self {
        Self {
            empty: false,
            matches: false,
            count,
        }
    }
}

/// A slot write produced by [`plan_insert`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SlotOp {
    /// Raise the count of the equal stack in `slot` to `new_count`.
    TopUp {
        /// Slot index.
        slot: u32,
        /// Count after the write.
        new_count: u32,
    },
    /// Put a fresh stack of `count` items into the empty `slot`.
    Place {
        /// Slot index.
        slot: u32,
        /// Count of the new stack.
        count: u32,
    },
}

/// Result of [`plan_insert`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergePlan {
    /// Writes to apply, in order.
    pub ops: Vec<SlotOp>,
    /// Items that did not fit (`0` = everything was accepted).
    pub remainder: u32,
}

/// Plans inserting `incoming` items with maximum stack size `max` into `slots`.
///
/// Pass 1 tops up equal stacks (only when `max > 1`), pass 2 fills empty slots with at most
/// `max` items each. A `max` of `0` is treated as `1`.
#[must_use]
pub fn plan_insert(slots: &[SlotView], incoming: u32, max: u32) -> MergePlan {
    let max = max.max(1);
    let mut remaining = incoming;
    let mut ops = Vec::new();
    if max > 1 {
        for (i, slot) in slots.iter().enumerate() {
            if remaining == 0 {
                break;
            }
            if slot.empty || !slot.matches || slot.count >= max || slot.count == 0 {
                continue;
            }
            let add = remaining.min(max - slot.count);
            let Ok(index) = u32::try_from(i) else { break };
            ops.push(SlotOp::TopUp {
                slot: index,
                new_count: slot.count + add,
            });
            remaining -= add;
        }
    }
    for (i, slot) in slots.iter().enumerate() {
        if remaining == 0 {
            break;
        }
        if !slot.empty {
            continue;
        }
        let put = remaining.min(max);
        let Ok(index) = u32::try_from(i) else { break };
        ops.push(SlotOp::Place { slot: index, count: put });
        remaining -= put;
    }
    MergePlan { ops, remainder: remaining }
}

/// Decodes the single VarInt of a `max_stack_size` data component value (`1..=99`).
#[must_use]
pub fn parse_max_stack_component(bytes: &[u8]) -> Option<u8> {
    let mut value: u32 = 0;
    for (i, b) in bytes.iter().enumerate().take(5) {
        value |= u32::from(b & 0x7f) << (7 * u32::try_from(i).ok()?);
        if b & 0x80 == 0 {
            return u8::try_from(value).ok().filter(|v| (1..=99).contains(v));
        }
    }
    None
}

/// The stack size limit that applies: `component` when given, otherwise `item_max`, clamped to
/// `1..=99`. Since plan 16 (API v0.2) the plugin passes the host's `get-max-count`, which already
/// honours the `max_stack_size` component, and no component.
#[must_use]
pub fn effective_max(item_max: u8, component: Option<u8>) -> u8 {
    component.unwrap_or(item_max).clamp(1, 99)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merges_into_equal_stacks_before_empty_slots() {
        let slots = [SlotView::empty(), SlotView::equal(60), SlotView::other(10), SlotView::equal(63)];
        let plan = plan_insert(&slots, 10, 64);
        assert_eq!(
            plan.ops,
            vec![
                SlotOp::TopUp { slot: 1, new_count: 64 },
                SlotOp::TopUp { slot: 3, new_count: 64 },
                SlotOp::Place { slot: 0, count: 5 },
            ]
        );
        assert_eq!(plan.remainder, 0);
    }

    #[test]
    fn respects_the_maximum_and_reports_the_remainder() {
        let slots = [SlotView::equal(64), SlotView::other(1), SlotView::empty()];
        let plan = plan_insert(&slots, 100, 64);
        assert_eq!(plan.ops, vec![SlotOp::Place { slot: 2, count: 64 }]);
        assert_eq!(plan.remainder, 36);
    }

    #[test]
    fn unstackable_items_never_merge() {
        let slots = [SlotView::equal(1), SlotView::empty(), SlotView::empty()];
        let plan = plan_insert(&slots, 1, 1);
        assert_eq!(plan.ops, vec![SlotOp::Place { slot: 1, count: 1 }]);
        assert_eq!(plan.remainder, 0);
        // max 0 is treated as 1
        assert_eq!(plan_insert(&slots, 1, 0), plan);
    }

    #[test]
    fn full_container_accepts_nothing() {
        let slots = [SlotView::other(64), SlotView::equal(16), SlotView::other(3)];
        let plan = plan_insert(&slots, 5, 16);
        assert!(plan.ops.is_empty());
        assert_eq!(plan.remainder, 5);
    }

    #[test]
    fn zero_incoming_and_no_slots_are_noops() {
        assert_eq!(plan_insert(&[SlotView::empty()], 0, 64), MergePlan { ops: vec![], remainder: 0 });
        assert_eq!(plan_insert(&[], 7, 64), MergePlan { ops: vec![], remainder: 7 });
    }

    #[test]
    fn splits_across_several_empty_slots() {
        let slots = [SlotView::empty(), SlotView::empty(), SlotView::empty()];
        let plan = plan_insert(&slots, 40, 16);
        assert_eq!(
            plan.ops,
            vec![
                SlotOp::Place { slot: 0, count: 16 },
                SlotOp::Place { slot: 1, count: 16 },
                SlotOp::Place { slot: 2, count: 8 },
            ]
        );
        assert_eq!(plan.remainder, 0);
    }

    #[test]
    fn never_overflows_on_huge_counts() {
        let slots = [SlotView::equal(u32::MAX - 1)];
        let plan = plan_insert(&slots, u32::MAX, 64);
        assert_eq!(plan.remainder, u32::MAX);
        assert!(plan.ops.is_empty());
    }

    #[test]
    fn max_stack_component_decodes_a_varint() {
        assert_eq!(parse_max_stack_component(&[1]), Some(1));
        assert_eq!(parse_max_stack_component(&[16]), Some(16));
        assert_eq!(parse_max_stack_component(&[0]), None);
        assert_eq!(parse_max_stack_component(&[0x80]), None);
        assert_eq!(parse_max_stack_component(&[0xe4, 0x00]), None, "100 is out of range");
        assert_eq!(parse_max_stack_component(&[]), None);
        assert_eq!(effective_max(64, Some(1)), 1);
        assert_eq!(effective_max(64, None), 64);
        assert_eq!(effective_max(0, None), 1);
    }
}
