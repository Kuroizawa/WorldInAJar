//! Crash-safe journal of structural operations (combine / detach), Plan 07 F.
//!
//! A combination or detachment switches the repository records to **new cells** and then
//! composes the old snapshots into the new cells' snapshots over several ticks. A crash in
//! between leaves records pointing at cells without a snapshot while the old snapshot files
//! still exist. Every operation is therefore written to `pending_ops.json` (atomically, by the
//! plugin) **before** the records can be persisted, and removed after completion. On load,
//! each persisted operation whose target snapshot is missing is composed again.
//!
//! This module is the pure part: the model, the JSON codec and the derivations (compose plan,
//! relocation targets) that the plugin needs to re-run an operation. Everything is derivable
//! from the old/new [`JarRecord`]s plus the two cell offsets, because an old assembly cell `c`
//! lands in the new assembly at `c + offset`.

use crate::assembly::Cell;
use crate::error::CoreError;
use crate::ids::JarId;
use crate::interior_geo::CellGeo;
use crate::record::JarRecord;
use crate::relocate::RelocTarget;
use crate::repo::{record_from_value, record_to_value};
use serde_json::{Map, Value};
use std::collections::HashSet;

/// Current `pending_ops.json` schema version.
pub const PENDING_OPS_VERSION: i64 = 1;

/// Schema version written when a record of the journal is turned (plan 19): a plugin that does
/// not know `rotation` refuses the journal instead of completing the operation with unturned
/// records. Journals without a turned record keep version 1, so 1.3.0 can still read them.
pub const PENDING_OPS_VERSION_ROTATED: i64 = 2;

/// The records and offsets of one structural operation.
#[derive(Clone, Debug, PartialEq)]
pub enum OpData {
    /// Combination: the old `target` (same id as `combined`) and the optional held `source`
    /// were merged into `combined`, which lives in a new cell.
    Attach {
        /// The target record **before** the operation (old cell).
        target: JarRecord,
        /// The combined record (new cell, same id as the target).
        combined: JarRecord,
        /// The held jar's record before the operation (removed at completion); `None` for a
        /// blank jar (no interior to copy).
        source: Option<JarRecord>,
        /// Offset (assembly cells) of the target's old assembly inside the combined one.
        target_offset: [i32; 3],
        /// Offset (assembly cells) of the source's assembly inside the combined one.
        source_offset: [i32; 3],
    },
    /// Detachment: `old` was split into `remaining` (same id, new cell) and `detached` (new id,
    /// new cell).
    Detach {
        /// The record **before** the operation (old cell).
        old: JarRecord,
        /// The remaining jar (same id as `old`, new cell).
        remaining: JarRecord,
        /// The detached jar (new id, new cell, carried).
        detached: JarRecord,
        /// Offset (assembly cells) of the old assembly inside the remaining one.
        remaining_offset: [i32; 3],
        /// Offset (assembly cells) of the old assembly inside the detached one.
        detached_offset: [i32; 3],
    },
}

/// One persisted operation.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingOpRecord {
    /// In-memory operation id (unique within the journal).
    pub op: u64,
    /// What the operation changes.
    pub data: OpData,
}

/// One snapshot source of a compose job.
#[derive(Clone, Debug, PartialEq)]
pub struct SourcePlan {
    /// Cell index of the source (old) snapshot.
    pub cell: i32,
    /// Geometry of the source cell.
    pub geo: CellGeo,
    /// Offset applied to `cells` when placing them into the target assembly.
    pub offset_cells: [i32; 3],
    /// Source assembly cells to copy (old coordinates).
    pub cells: Vec<Cell>,
}

/// One compose job: the target cell and the sources feeding it.
#[derive(Clone, Debug, PartialEq)]
pub struct ComposePlan {
    /// Cell index whose snapshot is produced.
    pub target_cell: i32,
    /// Jar owning the target cell.
    pub target_jar: JarId,
    /// Geometry of the target cell.
    pub target_geo: CellGeo,
    /// Snapshot sources.
    pub sources: Vec<SourcePlan>,
}

/// One abandoned cell and where its parts went (mirror of the plugin's `OldCell`).
#[derive(Clone, Debug, PartialEq)]
pub struct OldCellPlan {
    /// Jar that owns the sessions living in the old cell.
    pub old_jar: JarId,
    /// Index of the abandoned cell.
    pub old_cell: i32,
    /// Geometry of the abandoned cell.
    pub old_geo: CellGeo,
    /// Destinations of the cell's assembly cells.
    pub targets: Vec<RelocTarget>,
}

impl PendingOpRecord {
    /// Every record the operation carries.
    #[must_use]
    pub fn records(&self) -> Vec<&JarRecord> {
        match &self.data {
            OpData::Attach { target, combined, source, .. } => {
                let mut v = vec![target, combined];
                if let Some(s) = source {
                    v.push(s);
                }
                v
            }
            OpData::Detach { old, remaining, detached, .. } => vec![old, remaining, detached],
        }
    }

    /// Jar ids that must stay reserved (no place/break/enter) while the operation runs.
    #[must_use]
    pub fn reserved_ids(&self) -> Vec<JarId> {
        match &self.data {
            OpData::Attach { target, source, .. } => {
                let mut v = vec![target.id()];
                if let Some(s) = source {
                    v.push(s.id());
                }
                v
            }
            OpData::Detach { old, detached, .. } => vec![old.id(), detached.id()],
        }
    }

    /// `(jar id, cell)` of every record the operation created. The operation took effect
    /// (records were switched and persisted) exactly when the repository holds these cells.
    #[must_use]
    pub fn new_records(&self) -> Vec<(JarId, i32)> {
        match &self.data {
            OpData::Attach { combined, .. } => vec![(combined.id(), combined.cell())],
            OpData::Detach {
                remaining, detached, ..
            } => vec![(remaining.id(), remaining.cell()), (detached.id(), detached.cell())],
        }
    }

    /// Jar that receives an occupant who maps into no destination part.
    #[must_use]
    pub fn fallback(&self) -> JarId {
        match &self.data {
            OpData::Attach { combined, .. } => combined.id(),
            OpData::Detach { remaining, .. } => remaining.id(),
        }
    }

    /// Old cell indices abandoned by the operation.
    #[must_use]
    pub fn old_cell_indices(&self) -> Vec<i32> {
        match &self.data {
            OpData::Attach { target, source, .. } => {
                let mut v = vec![target.cell()];
                if let Some(s) = source {
                    v.push(s.cell());
                }
                v
            }
            OpData::Detach { old, .. } => vec![old.cell()],
        }
    }

    /// The compose jobs of the operation (one for a combination, two for a detachment).
    #[must_use]
    pub fn compose_plans(&self, stride: i32, gap: i32, base_y: i32) -> Vec<ComposePlan> {
        let geo = |r: &JarRecord| CellGeo::from_record_with_layout(r, stride, gap, base_y);
        match &self.data {
            OpData::Attach {
                target,
                combined,
                source,
                target_offset,
                source_offset,
            } => {
                let mut sources = vec![SourcePlan {
                    cell: target.cell(),
                    geo: geo(target),
                    offset_cells: *target_offset,
                    cells: target.interior_assembly().cells().to_vec(),
                }];
                if let Some(src) = source {
                    sources.push(SourcePlan {
                        cell: src.cell(),
                        geo: geo(src),
                        offset_cells: *source_offset,
                        cells: src.interior_assembly().cells().to_vec(),
                    });
                }
                vec![ComposePlan {
                    target_cell: combined.cell(),
                    target_jar: combined.id(),
                    target_geo: geo(combined),
                    sources,
                }]
            }
            OpData::Detach {
                old,
                remaining,
                detached,
                remaining_offset,
                detached_offset,
            } => [(detached, detached_offset), (remaining, remaining_offset)]
                .into_iter()
                .map(|(new, offset)| ComposePlan {
                    target_cell: new.cell(),
                    target_jar: new.id(),
                    target_geo: geo(new),
                    sources: vec![SourcePlan {
                        cell: old.cell(),
                        geo: geo(old),
                        offset_cells: *offset,
                        cells: old_cells_of(new, *offset),
                    }],
                })
                .collect(),
        }
    }

    /// The abandoned cells with the destinations of their parts (occupant relocation).
    #[must_use]
    pub fn old_cell_plans(&self, stride: i32, gap: i32, base_y: i32) -> Vec<OldCellPlan> {
        let geo = |r: &JarRecord| CellGeo::from_record_with_layout(r, stride, gap, base_y);
        match &self.data {
            OpData::Attach {
                target,
                combined,
                source,
                target_offset,
                source_offset,
            } => {
                let mut out = vec![OldCellPlan {
                    old_jar: target.id(),
                    old_cell: target.cell(),
                    old_geo: geo(target),
                    targets: vec![RelocTarget {
                        jar: combined.id(),
                        new_geo: geo(combined),
                        offset_cells: *target_offset,
                        cells: target.interior_assembly().cells().iter().copied().collect::<HashSet<_>>(),
                    }],
                }];
                if let Some(src) = source {
                    out.push(OldCellPlan {
                        old_jar: src.id(),
                        old_cell: src.cell(),
                        old_geo: geo(src),
                        targets: vec![RelocTarget {
                            jar: combined.id(),
                            new_geo: geo(combined),
                            offset_cells: *source_offset,
                            cells: src.interior_assembly().cells().iter().copied().collect::<HashSet<_>>(),
                        }],
                    });
                }
                out
            }
            OpData::Detach {
                old,
                remaining,
                detached,
                remaining_offset,
                detached_offset,
            } => vec![OldCellPlan {
                old_jar: old.id(),
                old_cell: old.cell(),
                old_geo: geo(old),
                targets: vec![
                    RelocTarget {
                        jar: remaining.id(),
                        new_geo: geo(remaining),
                        offset_cells: *remaining_offset,
                        cells: old_cells_of(remaining, *remaining_offset).into_iter().collect(),
                    },
                    RelocTarget {
                        jar: detached.id(),
                        new_geo: geo(detached),
                        offset_cells: *detached_offset,
                        cells: old_cells_of(detached, *detached_offset).into_iter().collect(),
                    },
                ],
            }],
        }
    }
}

/// `old = new - offset`: the cells (old coordinates) that moved into `new` with `offset`.
fn old_cells_of(new: &JarRecord, offset: [i32; 3]) -> Vec<Cell> {
    new.interior_assembly()
        .cells()
        .iter()
        .map(|c| {
            Cell::new(
                c.x.wrapping_sub(offset[0]),
                c.y.wrapping_sub(offset[1]),
                c.z.wrapping_sub(offset[2]),
            )
        })
        .collect()
}

/// The journal: every operation currently in flight.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PendingOps {
    ops: Vec<PendingOpRecord>,
}

impl PendingOps {
    /// Creates an empty journal.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of journaled operations.
    #[must_use]
    pub fn len(&self) -> usize {
        self.ops.len()
    }

    /// Whether the journal is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// The journaled operations in insertion order.
    #[must_use]
    pub fn ops(&self) -> &[PendingOpRecord] {
        &self.ops
    }

    /// Adds (or replaces, by `op` id) an operation.
    pub fn add(&mut self, record: PendingOpRecord) {
        self.ops.retain(|o| o.op != record.op);
        self.ops.push(record);
    }

    /// Removes the operation `op`; returns whether it existed.
    pub fn remove(&mut self, op: u64) -> bool {
        let before = self.ops.len();
        self.ops.retain(|o| o.op != op);
        before != self.ops.len()
    }

    /// Removes every operation.
    pub fn clear(&mut self) {
        self.ops.clear();
    }

    /// Serializes the journal (`{"version":1,"ops":[...]}`), pretty-printed.
    #[must_use]
    pub fn to_json(&self) -> String {
        let mut root = Map::new();
        let rotated = self.ops.iter().any(|o| o.records().iter().any(|r| !r.rotation().is_identity()));
        let version = if rotated { PENDING_OPS_VERSION_ROTATED } else { PENDING_OPS_VERSION };
        root.insert("version".to_owned(), Value::from(version));
        root.insert(
            "ops".to_owned(),
            Value::Array(self.ops.iter().map(op_to_value).collect()),
        );
        let mut out = serde_json::to_string_pretty(&Value::Object(root)).unwrap_or_else(|_| "{}".to_owned());
        out.push('\n');
        out
    }

    /// Parses a journal. Any syntax, version or entry error fails the whole parse so the plugin
    /// can quarantine the file (a half-understood journal must never be partially applied).
    pub fn from_json(text: &str) -> Result<Self, CoreError> {
        let root: Value = serde_json::from_str(text)
            .map_err(|e| CoreError::Parse(format!("Invalid pending_ops.json syntax: {e}")))?;
        let obj = root
            .as_object()
            .ok_or_else(|| CoreError::Parse("pending_ops.json root must be a JSON object".to_owned()))?;
        let version = obj
            .get("version")
            .and_then(Value::as_i64)
            .ok_or_else(|| CoreError::Parse("pending_ops.json is missing integer 'version'".to_owned()))?;
        if version != PENDING_OPS_VERSION && version != PENDING_OPS_VERSION_ROTATED {
            return Err(CoreError::Parse(format!(
                "Unsupported pending_ops.json version: {version} (supported: {PENDING_OPS_VERSION}, {PENDING_OPS_VERSION_ROTATED})"
            )));
        }
        let mut out = Self::new();
        let Some(ops) = obj.get("ops") else {
            return Ok(out);
        };
        let arr = ops
            .as_array()
            .ok_or_else(|| CoreError::Parse("pending_ops.json 'ops' must be an array".to_owned()))?;
        for (i, item) in arr.iter().enumerate() {
            let rec = op_from_value(item)
                .map_err(|e| CoreError::Parse(format!("pending_ops.json op #{i}: {e}")))?;
            out.add(rec);
        }
        Ok(out)
    }
}

fn offset_value(o: [i32; 3]) -> Value {
    Value::from(o.to_vec())
}

fn offset_from(v: Option<&Value>, key: &str) -> Result<[i32; 3], String> {
    let arr = v
        .and_then(Value::as_array)
        .ok_or_else(|| format!("missing array field '{key}'"))?;
    if arr.len() != 3 {
        return Err(format!("'{key}' must have 3 integers"));
    }
    let mut out = [0i32; 3];
    for (slot, e) in out.iter_mut().zip(arr) {
        *slot = e
            .as_i64()
            .and_then(|n| i32::try_from(n).ok())
            .ok_or_else(|| format!("'{key}' element must be a 32-bit integer"))?;
    }
    Ok(out)
}

fn record_from(v: Option<&Value>, key: &str) -> Result<JarRecord, String> {
    let value = v.ok_or_else(|| format!("missing record '{key}'"))?;
    record_from_value(value).map_err(|e| format!("record '{key}': {e}"))
}

fn op_to_value(op: &PendingOpRecord) -> Value {
    let mut m = Map::new();
    m.insert("op".to_owned(), Value::from(op.op));
    match &op.data {
        OpData::Attach {
            target,
            combined,
            source,
            target_offset,
            source_offset,
        } => {
            m.insert("kind".to_owned(), Value::from("attach"));
            m.insert("target".to_owned(), record_to_value(target));
            m.insert("combined".to_owned(), record_to_value(combined));
            if let Some(s) = source {
                m.insert("source".to_owned(), record_to_value(s));
            }
            m.insert("target_offset".to_owned(), offset_value(*target_offset));
            m.insert("source_offset".to_owned(), offset_value(*source_offset));
        }
        OpData::Detach {
            old,
            remaining,
            detached,
            remaining_offset,
            detached_offset,
        } => {
            m.insert("kind".to_owned(), Value::from("detach"));
            m.insert("old".to_owned(), record_to_value(old));
            m.insert("remaining".to_owned(), record_to_value(remaining));
            m.insert("detached".to_owned(), record_to_value(detached));
            m.insert("remaining_offset".to_owned(), offset_value(*remaining_offset));
            m.insert("detached_offset".to_owned(), offset_value(*detached_offset));
        }
    }
    Value::Object(m)
}

fn op_from_value(v: &Value) -> Result<PendingOpRecord, String> {
    let obj = v.as_object().ok_or_else(|| "entry is not an object".to_owned())?;
    let op = obj
        .get("op")
        .and_then(Value::as_u64)
        .ok_or_else(|| "missing integer field 'op'".to_owned())?;
    let kind = obj
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing string field 'kind'".to_owned())?;
    let data = match kind {
        "attach" => OpData::Attach {
            target: record_from(obj.get("target"), "target")?,
            combined: record_from(obj.get("combined"), "combined")?,
            source: match obj.get("source") {
                None | Some(Value::Null) => None,
                s => Some(record_from(s, "source")?),
            },
            target_offset: offset_from(obj.get("target_offset"), "target_offset")?,
            source_offset: offset_from(obj.get("source_offset"), "source_offset")?,
        },
        "detach" => OpData::Detach {
            old: record_from(obj.get("old"), "old")?,
            remaining: record_from(obj.get("remaining"), "remaining")?,
            detached: record_from(obj.get("detached"), "detached")?,
            remaining_offset: offset_from(obj.get("remaining_offset"), "remaining_offset")?,
            detached_offset: offset_from(obj.get("detached_offset"), "detached_offset")?,
        },
        other => return Err(format!("unknown kind '{other}'")),
    };
    Ok(PendingOpRecord { op, data })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assembly::{JarAssembly, JarPart};
    use crate::face::Face;
    use crate::ids::JarId;

    const SCALE: i32 = 16;

    fn rec(id: u128, cell: i32, assembly: &JarAssembly, placed: bool) -> JarRecord {
        JarRecord::new(
            JarId::from_u128(id),
            None,
            "world|minecraft:overworld",
            10,
            64,
            20,
            Some(Face::North),
            0,
            0,
            0,
            cell,
            SCALE,
            assembly.parts().to_vec(),
            placed,
        )
        .expect("record")
    }

    fn two_by_one() -> JarAssembly {
        JarAssembly::cuboid(2, 1, 1).expect("assembly")
    }

    fn attach_op() -> PendingOpRecord {
        let target_asm = JarAssembly::single();
        let source_asm = JarAssembly::single();
        let target = rec(1, 5, &target_asm, true);
        let source = rec(2, 6, &source_asm, false);
        let combined = rec(1, 7, &two_by_one(), true);
        PendingOpRecord {
            op: 3,
            data: OpData::Attach {
                target,
                combined,
                source: Some(source),
                target_offset: [0, 0, 0],
                source_offset: [1, 0, 0],
            },
        }
    }

    fn detach_op() -> PendingOpRecord {
        let old = rec(1, 5, &two_by_one(), true);
        let remaining = rec(1, 8, &JarAssembly::single(), true);
        let detached = rec(9, 9, &JarAssembly::single(), false);
        PendingOpRecord {
            op: 4,
            data: OpData::Detach {
                old,
                remaining,
                detached,
                remaining_offset: [0, 0, 0],
                detached_offset: [-1, 0, 0],
            },
        }
    }

    #[test]
    fn json_roundtrip_attach_and_detach() {
        let mut j = PendingOps::new();
        j.add(attach_op());
        j.add(detach_op());
        let text = j.to_json();
        let back = PendingOps::from_json(&text).expect("parse");
        assert_eq!(back, j);
        assert_eq!(back.len(), 2);
        // deterministic output
        assert_eq!(back.to_json(), text);
    }

    #[test]
    fn a_turned_record_writes_version_2_and_roundtrips() {
        use crate::rotation::Rotation;
        let mut j = PendingOps::new();
        j.add(detach_op());
        assert!(j.to_json().contains("\"version\": 1"), "unturned journals stay readable by 1.3.0");
        let mut op = attach_op();
        if let OpData::Attach { combined, .. } = &mut op.data {
            *combined = combined.clone().with_rotation(Rotation::from_quarter_turns(3), Some(Face::West)).expect("turn");
        }
        j.add(op);
        let text = j.to_json();
        assert!(text.contains("\"version\": 2"), "{text}");
        let back = PendingOps::from_json(&text).expect("parse");
        assert_eq!(back, j);
        let turned = back.ops().iter().flat_map(PendingOpRecord::records).find(|r| !r.rotation().is_identity());
        assert_eq!(turned.map(|r| (r.rotation().quarter_turns(), r.front())), Some((3, Some(Face::West))));
    }

    #[test]
    fn blank_attach_has_no_source() {
        let mut op = attach_op();
        if let OpData::Attach { source, .. } = &mut op.data {
            *source = None;
        }
        let mut j = PendingOps::new();
        j.add(op.clone());
        let back = PendingOps::from_json(&j.to_json()).expect("parse");
        assert_eq!(back.ops(), &[op.clone()]);
        assert_eq!(op.reserved_ids().len(), 1);
        assert_eq!(op.compose_plans(320, 24, 64).first().map(|p| p.sources.len()), Some(1));
    }

    #[test]
    fn empty_journal_roundtrips_and_add_replaces_by_id() {
        let j = PendingOps::new();
        assert!(PendingOps::from_json(&j.to_json()).expect("parse").is_empty());
        let mut j = PendingOps::new();
        j.add(attach_op());
        j.add(attach_op());
        assert_eq!(j.len(), 1);
        assert!(j.remove(3));
        assert!(!j.remove(3));
        assert!(j.is_empty());
        j.add(attach_op());
        j.clear();
        assert!(j.is_empty());
    }

    #[test]
    fn parse_errors_fail_the_whole_file() {
        assert!(PendingOps::from_json("nope").is_err());
        assert!(PendingOps::from_json("[]").is_err());
        assert!(PendingOps::from_json(r#"{"ops":[]}"#).is_err());
        assert!(PendingOps::from_json(r#"{"version":3,"ops":[]}"#).is_err());
        assert!(PendingOps::from_json(r#"{"version":1,"ops":{}}"#).is_err());
        assert!(PendingOps::from_json(r#"{"version":1,"ops":[{"op":1,"kind":"bogus"}]}"#).is_err());
        assert!(PendingOps::from_json(r#"{"version":1,"ops":[3]}"#).is_err());
        // missing 'ops' key is an empty journal
        assert!(PendingOps::from_json(r#"{"version":1}"#).expect("ok").is_empty());
    }

    #[test]
    fn attach_derivations() {
        let op = attach_op();
        assert_eq!(op.reserved_ids(), vec![JarId::from_u128(1), JarId::from_u128(2)]);
        assert_eq!(op.new_records(), vec![(JarId::from_u128(1), 7)]);
        assert_eq!(op.fallback(), JarId::from_u128(1));
        assert_eq!(op.old_cell_indices(), vec![5, 6]);
        let plans = op.compose_plans(320, 24, 64);
        assert_eq!(plans.len(), 1);
        let p = plans.first().expect("plan");
        assert_eq!(p.target_cell, 7);
        assert_eq!(p.sources.len(), 2);
        assert_eq!(p.sources.first().map(|s| (s.cell, s.offset_cells)), Some((5, [0, 0, 0])));
        assert_eq!(p.sources.get(1).map(|s| (s.cell, s.offset_cells)), Some((6, [1, 0, 0])));
        let olds = op.old_cell_plans(320, 24, 64);
        assert_eq!(olds.len(), 2);
        let second = olds.get(1).expect("source old cell");
        assert_eq!(second.old_jar, JarId::from_u128(2));
        assert_eq!(second.targets.first().map(|t| t.offset_cells), Some([1, 0, 0]));
    }

    #[test]
    fn detach_derivations_recover_old_cells_from_new_ones() {
        let op = detach_op();
        assert_eq!(op.reserved_ids(), vec![JarId::from_u128(1), JarId::from_u128(9)]);
        assert_eq!(op.new_records(), vec![(JarId::from_u128(1), 8), (JarId::from_u128(9), 9)]);
        assert_eq!(op.fallback(), JarId::from_u128(1));
        assert_eq!(op.old_cell_indices(), vec![5]);
        let plans = op.compose_plans(320, 24, 64);
        assert_eq!(plans.len(), 2);
        let detached = plans.first().expect("detached plan");
        assert_eq!(detached.target_cell, 9);
        // the detached single cell (0,0,0) came from old cell (1,0,0): old = new - offset.
        assert_eq!(detached.sources.first().map(|s| s.cells.clone()), Some(vec![Cell::new(1, 0, 0)]));
        let remaining = plans.get(1).expect("remaining plan");
        assert_eq!(remaining.sources.first().map(|s| s.cells.clone()), Some(vec![Cell::new(0, 0, 0)]));
        let olds = op.old_cell_plans(320, 24, 64);
        assert_eq!(olds.len(), 1);
        let targets = &olds.first().expect("old").targets;
        assert_eq!(targets.len(), 2);
        assert!(targets.first().is_some_and(|t| t.cells.contains(&Cell::new(0, 0, 0))));
        assert!(targets.get(1).is_some_and(|t| t.cells.contains(&Cell::new(1, 0, 0))));
    }

    #[test]
    fn relocation_maps_into_the_expected_part() {
        // An occupant in old cell (1,0,0) of the 2x1x1 jar ends up in the detached jar.
        let op = detach_op();
        let olds = op.old_cell_plans(320, 24, 64);
        let old = olds.first().expect("old");
        let s = f64::from(SCALE);
        let pos = [old.old_geo.min[0] as f64 + s + 3.0, old.old_geo.min[1] as f64 + 2.0, old.old_geo.min[2] as f64 + 4.0];
        let (jar, np) = crate::relocate::relocate(&old.old_geo, pos, &old.targets).expect("maps");
        assert_eq!(jar, JarId::from_u128(9));
        let dest_min = old.targets.get(1).expect("detached target").new_geo.min;
        assert_eq!(np, [f64::from(dest_min[0]) + 3.0, f64::from(dest_min[1]) + 2.0, f64::from(dest_min[2]) + 4.0]);
    }

    #[test]
    fn unused_part_helper_compiles() {
        // Keep JarPart imported for readers: a flat part is a valid single-cell assembly.
        let p = JarPart::flat(0, 0, 1, 1).expect("part");
        assert_eq!(JarAssembly::new(vec![p]).expect("asm").cells().len(), 1);
    }
}
