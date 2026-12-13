//! Pure in-memory jar repository, O(1) footprint index, and JSON codec.
//!
//! File I/O is intentionally outside `wiaj-core`; the plugin handles atomic file writes.
//!
//! Java: `JarRepository` (adapted per plan R6: JSON schema, quarantine, O(1) footprint index).

use crate::assembly::{JarAssembly, JarPart};
use crate::carrier_index::{CarrierIndex, Holder};
use crate::doomed::DoomedList;
use crate::error::CoreError;
use crate::face::Face;
use crate::ids::{JarId, PlayerId};
use crate::lore::cmp_case_insensitive;
use crate::rotation::Rotation;
use crate::record::{JarRecord, RespawnPoint};
use serde_json::{Map, Value};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// `jars.json` schema version written while no jar is turned (readable by 1.3.0 and older,
/// which ignore the plan 19 fields `rotation` and `front`).
pub const REPO_SCHEMA_VERSION: i64 = 1;

/// `jars.json` schema version written as soon as one jar has a rotation other than 0 (plan 19).
/// A plugin older than 1.4.0 refuses this version (it quarantines the file and allocates nothing)
/// instead of loading turned jars as unturned ones, whose footprints it would get wrong.
pub const REPO_SCHEMA_VERSION_ROTATED: i64 = 2;

/// Result of parsing a `jars.json` document into a [`JarRepository`].
#[derive(Clone, Debug, PartialEq)]
pub struct LoadOutcome {
    /// Loaded repository (with any invalid individual records preserved in quarantine).
    pub repo: JarRepository,
    /// Human-readable reason for each invalid individual record that was quarantined.
    pub skipped: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum FootprintEntry {
    One(JarId),
    Many(Vec<JarId>),
}

impl FootprintEntry {
    fn insert(&mut self, id: JarId) {
        match self {
            Self::One(existing) => {
                if *existing != id {
                    let first = *existing;
                    *self = Self::Many(vec![first, id]);
                }
            }
            Self::Many(list) => {
                if !list.contains(&id) {
                    list.push(id);
                }
            }
        }
    }

    /// Removes `id`; returns `true` if the entry is now empty and should be deleted.
    fn remove(&mut self, id: JarId) -> bool {
        match self {
            Self::One(existing) => *existing == id,
            Self::Many(list) => {
                list.retain(|x| *x != id);
                match list.len() {
                    0 => true,
                    1 => {
                        if let Some(&remaining) = list.first() {
                            *self = Self::One(remaining);
                        }
                        false
                    }
                    _ => false,
                }
            }
        }
    }

    fn first(&self) -> Option<JarId> {
        match self {
            Self::One(id) => Some(*id),
            Self::Many(list) => list.first().copied(),
        }
    }
}

/// Persisted interior cell layout parameters stored alongside `jars.json`.
///
/// Prevents silent cell relocation when `interior.allocation-stride`, `interior.cell-gap`,
/// or `interior.base-y` are edited after jars already exist.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct LayoutConfig {
    /// `interior.allocation-stride`.
    pub stride: i32,
    /// `interior.cell-gap`.
    pub gap: i32,
    /// `interior.base-y`.
    pub base_y: i32,
}

impl LayoutConfig {
    /// Constructs a [`LayoutConfig`] from a [`Config`](crate::config::Config).
    #[must_use]
    pub const fn from_config(config: &crate::config::Config) -> Self {
        Self {
            stride: config.interior.allocation_stride,
            gap: config.interior.cell_gap,
            base_y: config.interior.base_y,
        }
    }

    /// Returns the horizontal pitch `stride + gap`.
    #[must_use]
    pub const fn pitch(self) -> i32 {
        self.stride.saturating_add(self.gap)
    }

    /// Maximum combined interior size along X and Z for this layout, reserving room for the
    /// one-block margin shells on adjacent pitch squares (`stride` when `gap >= 2`, else
    /// `stride - (2 - gap)`).
    #[must_use]
    pub const fn maximum_interior_size(self) -> i32 {
        let shortfall = if self.gap < 2 {
            2_i32.saturating_sub(self.gap)
        } else {
            0
        };
        let eff = self.stride.saturating_sub(shortfall);
        if eff < 1 { 1 } else { eff }
    }

    /// Maximum combined interior height given the interior world's max build height, leaving one
    /// block above the top cell for the margin ceiling shell
    /// (`max(1, world_max_height - base_y - 1)`).
    #[must_use]
    pub const fn maximum_interior_height(self, world_max_height: i32) -> i32 {
        let diff = world_max_height
            .saturating_sub(self.base_y)
            .saturating_sub(1);
        if diff < 1 { 1 } else { diff }
    }
}

/// Pure in-memory store of all [`JarRecord`]s with O(1) footprint & cell lookup and JSON codec.
///
/// Java: `JarRepository`.
#[derive(Clone, Debug, PartialEq)]
pub struct JarRepository {
    records: BTreeMap<JarId, JarRecord>,
    portal_ids: BTreeSet<JarId>,
    cell_index: HashMap<i32, JarId>,
    layout: Option<LayoutConfig>,
    next_cell: i32,
    dirty: bool,
    poisoned: bool,
    quarantined: Vec<Value>,
    world_ids: HashMap<String, u32>,
    next_world_id: u32,
    footprint: HashMap<(u32, i32, i32, i32), FootprintEntry>,
    /// Spatial hash of **placed, portal-bearing** jars: `(world id, chunk x, chunk z)` -> jar ids
    /// whose exterior scan box overlaps that chunk (Plan 07 B1).
    portal_chunks: ChunkIndex,
    /// Spatial hash of **placed** jars for exterior-preview viewer discovery (Plan 09 A5):
    /// `(world id, chunk x, chunk z)` -> jar ids whose `center +- viewer_radius` box overlaps that
    /// chunk. A viewer is found by looking up the chunk it stands in, never by players x jars.
    viewer_chunks: ChunkIndex,
    /// Radius the `viewer_chunks` index was built for (`preview.exterior.viewer-distance`).
    viewer_radius: f64,
    doomed: DoomedList,
    sightings: CarrierIndex,
    /// Counts changes of records and of where jar items are: the voice routing polls it.
    revision: crate::containment::Revision,
}

impl Default for JarRepository {
    fn default() -> Self {
        Self::empty()
    }
}

impl JarRepository {
    /// Creates an empty repository with `next_cell = 0`.
    ///
    /// Java: `new JarRepository(...)` (before `load`).
    #[must_use]
    pub fn empty() -> Self {
        Self {
            records: BTreeMap::new(),
            portal_ids: BTreeSet::new(),
            cell_index: HashMap::new(),
            layout: None,
            next_cell: 0,
            dirty: false,
            poisoned: false,
            quarantined: Vec::new(),
            world_ids: HashMap::new(),
            next_world_id: 0,
            footprint: HashMap::new(),
            portal_chunks: ChunkIndex::default(),
            viewer_chunks: ChunkIndex::default(),
            viewer_radius: DEFAULT_VIEWER_RADIUS,
            doomed: DoomedList::new(),
            sightings: CarrierIndex::new(),
            revision: crate::containment::Revision::default(),
        }
    }

    /// Counter of changes that can move a jar: a record was stored or removed, or a sighting
    /// changed. The voice routing polls it; it is not part of equality.
    #[must_use]
    pub fn topology_revision(&self) -> u64 {
        self.revision.get()
    }

    /// Parses a `jars.json` document.
    ///
    /// Returns `Err(CoreError::Parse)` if the document is not valid JSON, lacks `"version"`, or
    /// has `"version" != 1` (so the caller can quarantine the file instead of overwriting it).
    /// Individual invalid jar entries are kept verbatim under `"quarantined"`, described in
    /// [`LoadOutcome::skipped`], and still reserve their `cell` number in `next_cell`.
    ///
    /// Java: `JarRepository.load` (adapted to JSON with quarantine).
    pub fn from_json(text: &str) -> Result<LoadOutcome, CoreError> {
        let root: Value = serde_json::from_str(text)
            .map_err(|e| CoreError::Parse(format!("Invalid jars.json syntax: {e}")))?;
        let obj = root
            .as_object()
            .ok_or_else(|| CoreError::Parse("jars.json root must be a JSON object".to_owned()))?;

        let version = obj
            .get("version")
            .and_then(Value::as_i64)
            .ok_or_else(|| {
                CoreError::Parse("jars.json is missing integer 'version' field".to_owned())
            })?;
        if version != REPO_SCHEMA_VERSION && version != REPO_SCHEMA_VERSION_ROTATED {
            return Err(CoreError::Parse(format!(
                "Unsupported jars.json version: {version} (supported: {REPO_SCHEMA_VERSION}, {REPO_SCHEMA_VERSION_ROTATED})"
            )));
        }

        let stored_next_cell = match obj.get("next_cell") {
            None => 0i32,
            Some(v) => v
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .ok_or_else(|| {
                    CoreError::Parse("jars.json 'next_cell' must be a 32-bit integer".to_owned())
                })?,
        };

        let stored_layout = match obj.get("layout") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let layout_obj = v.as_object().ok_or_else(|| {
                    CoreError::Parse("jars.json 'layout' must be a JSON object".to_owned())
                })?;
                let stride = parse_required_i32(layout_obj, "stride")
                    .map_err(|e| CoreError::Parse(format!("jars.json 'layout': {e}")))?;
                let gap = parse_required_i32(layout_obj, "gap")
                    .map_err(|e| CoreError::Parse(format!("jars.json 'layout': {e}")))?;
                let base_y = parse_required_i32(layout_obj, "base_y")
                    .map_err(|e| CoreError::Parse(format!("jars.json 'layout': {e}")))?;
                Some(LayoutConfig {
                    stride,
                    gap,
                    base_y,
                })
            }
        };

        let mut repo = Self::empty();
        repo.layout = stored_layout;
        let mut skipped = Vec::new();
        let mut max_next_cell = stored_next_cell;

        if let Some(existing_q) = obj.get("quarantined") {
            let arr = existing_q.as_array().ok_or_else(|| {
                CoreError::Parse("jars.json 'quarantined' must be an array".to_owned())
            })?;
            for item in arr {
                if let Some(cell) = extract_readable_cell(item) {
                    max_next_cell = max_next_cell.max(cell.saturating_add(1));
                }
                repo.quarantined.push(item.clone());
            }
        }

        if let Some(jars_val) = obj.get("jars") {
            let arr = jars_val
                .as_array()
                .ok_or_else(|| CoreError::Parse("jars.json 'jars' must be an array".to_owned()))?;
            for (idx, entry) in arr.iter().enumerate() {
                match parse_jar_record(entry) {
                    Ok(record) => {
                        max_next_cell = max_next_cell.max(record.cell().saturating_add(1));
                        repo.store_internal(record);
                    }
                    Err(reason) => {
                        if let Some(cell) = extract_readable_cell(entry) {
                            max_next_cell = max_next_cell.max(cell.saturating_add(1));
                        }
                        let id_hint = entry
                            .as_object()
                            .and_then(|m| m.get("id"))
                            .and_then(Value::as_str)
                            .unwrap_or("<unknown>");
                        skipped.push(format!(
                            "Skipping invalid jar record #{idx} ({id_hint}): {reason}"
                        ));
                        repo.quarantined.push(entry.clone());
                    }
                }
            }
        }

        if let Some(doomed_val) = obj.get("doomed") {
            let (list, bad) = DoomedList::from_value(doomed_val);
            if bad > 0 {
                skipped.push(format!("Skipped {bad} invalid entr(ies) of the 'doomed' list"));
            }
            repo.doomed = list;
        }

        if let Some(sightings_val) = obj.get("sightings") {
            let (index, bad) = CarrierIndex::from_value(sightings_val);
            if bad > 0 {
                skipped.push(format!("Skipped {bad} invalid entr(ies) of the 'sightings' list"));
            }
            repo.sightings = index;
        }

        repo.next_cell = max_next_cell;
        repo.dirty = false;
        Ok(LoadOutcome { repo, skipped })
    }

    /// Serializes the repository deterministically (records sorted by canonical UUID string),
    /// pretty-printed with a trailing newline.
    ///
    /// Preserves any quarantined records verbatim under `"quarantined"`.
    ///
    /// Java: `JarRepository.write` (JSON format).
    #[must_use]
    pub fn to_json(&self) -> String {
        let mut root = Map::new();
        let rotated = self.records.values().any(|r| !r.rotation().is_identity());
        let version = if rotated { REPO_SCHEMA_VERSION_ROTATED } else { REPO_SCHEMA_VERSION };
        root.insert("version".to_owned(), Value::from(version));
        root.insert("next_cell".to_owned(), Value::from(self.next_cell));
        if let Some(layout) = self.layout {
            let mut layout_obj = Map::new();
            layout_obj.insert("stride".to_owned(), Value::from(layout.stride));
            layout_obj.insert("gap".to_owned(), Value::from(layout.gap));
            layout_obj.insert("base_y".to_owned(), Value::from(layout.base_y));
            root.insert("layout".to_owned(), Value::Object(layout_obj));
        }
        let jars: Vec<Value> = self.records.values().map(record_to_json).collect();
        root.insert("jars".to_owned(), Value::Array(jars));
        if !self.doomed.is_empty() {
            root.insert("doomed".to_owned(), self.doomed.to_value());
        }
        if !self.sightings.is_empty() {
            root.insert("sightings".to_owned(), self.sightings.to_value());
        }
        if !self.quarantined.is_empty() {
            root.insert(
                "quarantined".to_owned(),
                Value::Array(self.quarantined.clone()),
            );
        }
        let mut out = serde_json::to_string_pretty(&Value::Object(root))
            .unwrap_or_else(|_| "{}".to_owned());
        out.push('\n');
        out
    }

    /// Returns the persisted interior layout parameters, if recorded.
    #[must_use]
    pub const fn layout(&self) -> Option<LayoutConfig> {
        self.layout
    }

    /// Records the active interior layout parameters and marks the repository dirty if changed.
    pub fn set_layout(&mut self, layout: LayoutConfig) {
        if self.layout != Some(layout) {
            self.layout = Some(layout);
            self.dirty = true;
        }
    }

    /// Returns `true` once if any mutation occurred since the last call, then clears the flag.
    pub fn take_dirty(&mut self) -> bool {
        std::mem::replace(&mut self.dirty, false)
    }

    /// Returns whether there are unsaved mutations.
    #[must_use]
    pub const fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// Marks the repository as having unsaved mutations (e.g. after a failed flush to disk).
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    /// Returns whether this repository is poisoned (e.g. corrupt file on disk; refuse cell allocation).
    #[must_use]
    pub const fn is_poisoned(&self) -> bool {
        self.poisoned
    }

    /// Sets the poisoned state (used by the plugin if `jars.json` failed to parse).
    pub fn set_poisoned(&mut self, poisoned: bool) {
        self.poisoned = poisoned;
    }

    /// Returns the next interior cell index that will be allocated.
    ///
    /// Java: `JarRepository.nextCell`.
    #[must_use]
    pub const fn next_cell(&self) -> i32 {
        self.next_cell
    }

    /// Allocates and consumes the next monotonic interior cell index using checked addition.
    ///
    /// Fails with [`CoreError::InvalidState`] if poisoned or [`CoreError::Overflow`] if `next_cell`
    /// would overflow `i32`.
    ///
    /// Java: `nextCell++` in `JarRepository`.
    pub fn allocate_cell(&mut self) -> Result<i32, CoreError> {
        if self.poisoned {
            return Err(CoreError::InvalidState(
                "Jar repository is poisoned; refusing to allocate a new cell".to_owned(),
            ));
        }
        let allocated = self.next_cell;
        self.next_cell = self
            .next_cell
            .checked_add(1)
            .ok_or_else(|| CoreError::Overflow("Cell index overflow".to_owned()))?;
        Ok(allocated)
    }

    /// Creates and stores a new placed jar record using [`JarRecord::default_portal_cell`].
    ///
    /// Validates `default_portal_cell` *before* allocating a cell index (matching Java).
    ///
    /// Java: `JarRepository.create`.
    #[allow(clippy::too_many_arguments)]
    pub fn create(
        &mut self,
        id: JarId,
        owner: Option<PlayerId>,
        world: impl Into<String>,
        x: i32,
        y: i32,
        z: i32,
        door: Face,
        scale: i32,
        assembly: &JarAssembly,
    ) -> Result<JarRecord, CoreError> {
        let normalized = assembly.normalized()?;
        let portal = JarRecord::default_portal_cell(&normalized, Some(door))?;
        let cell = self.allocate_cell()?;
        let record = JarRecord::new(
            id,
            owner,
            world,
            x,
            y,
            z,
            Some(door),
            portal.x(),
            portal.y(),
            portal.z(),
            cell,
            scale,
            normalized.parts().to_vec(),
            true,
        )?
        // Plan 19 §2.3: a new jar is unturned and its portal side is its front.
        .with_rotation(Rotation::IDENTITY, Some(door).filter(|f| f.is_horizontal()))?;
        self.store_internal(record.clone());
        self.dirty = true;
        Ok(record)
    }

    /// Creates and stores a new unplaced (carried) jar record.
    ///
    /// Consumes a cell index before validating the record (matching Java quirk §17 #22).
    ///
    /// Java: `JarRepository.createCarried`.
    #[allow(clippy::too_many_arguments)]
    pub fn create_carried(
        &mut self,
        id: JarId,
        owner: Option<PlayerId>,
        world: impl Into<String>,
        x: i32,
        y: i32,
        z: i32,
        door: Option<Face>,
        door_x: i32,
        door_y: i32,
        door_z: i32,
        scale: i32,
        assembly: &JarAssembly,
    ) -> Result<JarRecord, CoreError> {
        let cell = self.allocate_cell()?;
        let normalized = assembly.normalized()?;
        let record = JarRecord::new(
            id,
            owner,
            world,
            x,
            y,
            z,
            door,
            door_x,
            door_y,
            door_z,
            cell,
            scale,
            normalized.parts().to_vec(),
            false,
        )?;
        self.store_internal(record.clone());
        self.dirty = true;
        Ok(record)
    }

    /// Replaces `previous` in a brand-new interior cell while preserving `id`, `owner`, `scale`,
    /// and metadata (`name`, `last_holder`, `respawn`), and the rotation and front of `previous`
    /// (plan 19). `(x, y, z)` is the minimum corner of the outside footprint; `assembly` and the
    /// portal are in the interior frame.
    ///
    /// Consumes a cell index before validating the new record (matching Java quirk §17 #22).
    ///
    /// Java: `JarRepository.replaceInNewCell`.
    #[allow(clippy::too_many_arguments)]
    pub fn replace_in_new_cell(
        &mut self,
        previous: &JarRecord,
        world: impl Into<String>,
        x: i32,
        y: i32,
        z: i32,
        door: Option<Face>,
        door_x: i32,
        door_y: i32,
        door_z: i32,
        assembly: &JarAssembly,
        placed: bool,
    ) -> Result<JarRecord, CoreError> {
        let cell = self.allocate_cell()?;
        let normalized = assembly.normalized()?;
        let meta_source = self.records.get(&previous.id()).unwrap_or(previous);
        let record = JarRecord::new_with_meta(
            previous.id(),
            previous.owner(),
            world,
            x,
            y,
            z,
            door,
            door_x,
            door_y,
            door_z,
            cell,
            previous.scale(),
            normalized.parts().to_vec(),
            placed,
            meta_source.name().map(str::to_owned),
            meta_source.last_holder(),
            meta_source.respawn(),
        )?
        .with_epoch(meta_source.epoch())
        // Plan 19 §2.7: the new record keeps the rotation and front of `previous`.
        .with_rotation(previous.rotation(), previous.front())?;
        self.store_internal(record.clone());
        self.dirty = true;
        Ok(record)
    }

    /// Inserts or replaces a jar record by id. Does not mark dirty if identical to the stored record.
    ///
    /// Java: `JarRepository.put`.
    ///
    /// The item epoch never goes down: a record built from a copy read before a recall keeps the
    /// stored (higher) epoch, so a recalled jar's old items cannot become valid again (plan 12 D).
    pub fn put(&mut self, record: JarRecord) {
        let record = match self.records.get(&record.id()) {
            Some(old) if old.epoch() > record.epoch() => record.with_epoch(old.epoch()),
            _ => record,
        };
        if self.records.get(&record.id()) == Some(&record) {
            return;
        }
        self.store_internal(record);
        self.dirty = true;
        self.revision.bump();
    }

    /// Removes a jar record by id and marks dirty only if a record existed.
    ///
    /// Java: `JarRepository.remove`.
    pub fn remove(&mut self, id: JarId) -> Option<JarRecord> {
        let removed = self.records.remove(&id)?;
        self.doomed.remove(id);
        self.portal_ids.remove(&id);
        if self.cell_index.get(&removed.cell()) == Some(&id) {
            self.cell_index.remove(&removed.cell());
        }
        self.remove_footprint(&removed);
        self.remove_portal_chunks(&removed);
        self.remove_viewer_chunks(&removed);
        if self.sightings.forget(id) {
            self.dirty = true;
        }
        self.dirty = true;
        self.revision.bump();
        Some(removed)
    }

    // ---- Plan 07: portal spatial index --------------------------------------------------

    /// Whether any placed jar has a portal (cheap pre-test of the walk-through phase).
    #[must_use]
    pub fn has_placed_portals(&self) -> bool {
        !self.portal_chunks.map.is_empty()
    }

    /// Placed portal-bearing jars whose exterior scan box overlaps chunk `(cx, cz)` of `world`
    /// (spatial hash lookup; usually empty or a single id).
    #[must_use]
    pub fn portal_jars_in_chunk(&self, world: &str, cx: i32, cz: i32) -> Vec<JarId> {
        let Some(&world_id) = self.world_ids.get(world) else {
            return Vec::new();
        };
        self.portal_chunks.get(world_id, cx, cz).to_vec()
    }

    /// Recomputes the portal spatial index from the records and compares it to the maintained
    /// one (consistency check for tests and `/jar selftest`).
    #[must_use]
    pub fn portal_index_is_consistent(&self) -> bool {
        let mut expected: HashMap<(u32, i32, i32), Vec<JarId>> = HashMap::new();
        for record in self.records.values() {
            if !(record.placed() && record.has_portal()) {
                continue;
            }
            let Some(&world_id) = self.world_ids.get(record.world()) else {
                return false;
            };
            let (cx0, cz0, cx1, cz1) = portal_chunk_range(record);
            for cx in cx0..=cx1 {
                for cz in cz0..=cz1 {
                    expected.entry((world_id, cx, cz)).or_default().push(record.id());
                }
            }
        }
        expected_matches(&expected, &self.portal_chunks)
    }

    // ---- Plan 07: jar location sightings --------------------------------------------------

    /// The last recorded location of jar `id`'s item, if any.
    #[must_use]
    pub fn sighting(&self, id: JarId) -> Option<&crate::carrier_index::Sighting> {
        self.sightings.get(id)
    }

    /// The whole location index.
    #[must_use]
    pub const fn sightings(&self) -> &CarrierIndex {
        &self.sightings
    }

    /// Records an observation of jar `id`'s item (merge rules of [`CarrierIndex::record`]).
    /// Ignored for unknown jars. Marks the repository dirty only when the stored holder changed.
    pub fn record_sighting(&mut self, id: JarId, holder: Holder, tick: u64) -> bool {
        if !self.records.contains_key(&id) {
            return false;
        }
        let changed = self.sightings.record(id, holder, tick);
        if changed {
            self.dirty = true;
            self.revision.bump();
        }
        changed
    }

    /// Forgets the sighting of `id` (the jar was placed). Marks dirty when one existed.
    pub fn forget_sighting(&mut self, id: JarId) -> bool {
        let removed = self.sightings.forget(id);
        if removed {
            self.dirty = true;
            self.revision.bump();
        }
        removed
    }

    /// Jars last seen in `player`'s inventory (`false`) or ender chest (`true`).
    #[must_use]
    pub fn sightings_held_by(&self, player: PlayerId) -> Vec<(JarId, bool)> {
        self.sightings.held_by(player)
    }

    /// Whether any jar is last seen as a dropped item entity.
    #[must_use]
    pub fn has_item_entity_sightings(&self) -> bool {
        self.sightings.has_item_entities()
    }

    /// Resets every sighting tick to `tick` (call after loading: the tick counter restarts).
    pub fn rebase_sightings(&mut self, tick: u64) {
        self.sightings.rebase(tick);
    }

    /// The persisted doomed list (jars awaiting a deletion verdict, Plan 06 D2).
    #[must_use]
    pub const fn doomed(&self) -> &DoomedList {
        &self.doomed
    }

    /// Lists `id` as doomed for `grace` ticks. Returns `false` if it was already listed or does
    /// not exist. Marks the repository dirty when added.
    pub fn doom_add(&mut self, id: JarId, grace: u64) -> bool {
        if !self.records.contains_key(&id) || !self.doomed.add(id, grace) {
            return false;
        }
        self.dirty = true;
        true
    }

    /// Takes `id` off the doomed list. Returns whether it was listed; marks dirty when it was.
    pub fn doom_remove(&mut self, id: JarId) -> bool {
        if self.doomed.is_empty() {
            return false;
        }
        let removed = self.doomed.remove(id);
        if removed {
            self.dirty = true;
        }
        removed
    }

    /// Advances all doomed countdowns by `ticks`; returns the jars whose grace period ended
    /// (already removed from the list). Marks dirty when any expired.
    pub fn doom_advance(&mut self, ticks: u64) -> Vec<JarId> {
        if self.doomed.is_empty() {
            return Vec::new();
        }
        let expired = self.doomed.advance(ticks);
        if !expired.is_empty() {
            self.dirty = true;
        }
        expired
    }

    /// Looks up a jar record by id.
    ///
    /// Java: `JarRepository.byId`.
    #[must_use]
    pub fn by_id(&self, id: JarId) -> Option<&JarRecord> {
        self.records.get(&id)
    }

    /// O(1) lookup of the jar record currently allocated to layout cell `cell`.
    #[must_use]
    pub fn by_cell(&self, cell: i32) -> Option<&JarRecord> {
        let &id = self.cell_index.get(&cell)?;
        self.records.get(&id)
    }

    /// O(1) lookup of a placed jar occupying `(world, x, y, z)`.
    ///
    /// Java: `JarRepository.at` (upgraded from linear scan to O(1) footprint index).
    #[must_use]
    pub fn placed_at(&self, world: &str, x: i32, y: i32, z: i32) -> Option<&JarRecord> {
        let &world_id = self.world_ids.get(world)?;
        let entry = self.footprint.get(&(world_id, x, y, z))?;
        let id = entry.first()?;
        self.records.get(&id)
    }

    /// Alias for [`Self::placed_at`].
    ///
    /// Java: `JarRepository.at`.
    #[must_use]
    pub fn at(&self, world: &str, x: i32, y: i32, z: i32) -> Option<&JarRecord> {
        self.placed_at(world, x, y, z)
    }

    /// O(1) check whether any placed jar exists in any world.
    #[must_use]
    pub fn has_placed_jars(&self) -> bool {
        !self.footprint.is_empty()
    }

    /// Looks up all placed jars occupying `(x, y, z)` in any world (O(number of worlds)).
    ///
    /// Used by Pumpkin events that carry a block position without a world reference (non-player
    /// block breaks, piston extend/retract).
    #[must_use]
    pub fn placed_at_any_world(&self, x: i32, y: i32, z: i32) -> Vec<&JarRecord> {
        if self.footprint.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for &world_id in self.world_ids.values() {
            if let Some(entry) = self.footprint.get(&(world_id, x, y, z)) {
                match entry {
                    FootprintEntry::One(id) => {
                        if let Some(record) = self.records.get(id) {
                            out.push(record);
                        }
                    }
                    FootprintEntry::Many(ids) => {
                        for id in ids {
                            if let Some(record) = self.records.get(id) {
                                out.push(record);
                            }
                        }
                    }
                }
            }
        }
        out
    }

    /// Returns all currently placed jar ids in deterministic UUID order.
    #[must_use]
    pub fn placed_jar_ids(&self) -> Vec<JarId> {
        if self.footprint.is_empty() {
            return Vec::new();
        }
        self.records
            .values()
            .filter(|r| r.placed())
            .map(JarRecord::id)
            .collect()
    }

    /// Returns placed jar ids in any world that has at most `max_placed_per_world` placed jars
    /// and where at least one footprint block lies within Chebyshev distance `radius` of `pos`.
    ///
    /// Worlds with more than `max_placed_per_world` placed jars are skipped (the periodic integrity
    /// sweep handles them instead).
    #[must_use]
    pub fn placed_near_any_world(
        &self,
        pos: [i32; 3],
        radius: i32,
        max_placed_per_world: usize,
    ) -> Vec<JarId> {
        if self.footprint.is_empty() || radius < 0 {
            return Vec::new();
        }
        let mut by_world: HashMap<&str, Vec<&JarRecord>> = HashMap::new();
        for record in self.records.values() {
            if record.placed() {
                by_world.entry(record.world()).or_default().push(record);
            }
        }
        let mut hits = Vec::new();
        for records in by_world.values() {
            if records.len() > max_placed_per_world {
                continue;
            }
            for &record in records {
                let near = record.outside_assembly().cells().iter().any(|cell| {
                    let bx = record.x().wrapping_add(cell.x);
                    let by = record.y().wrapping_add(cell.y);
                    let bz = record.z().wrapping_add(cell.z);
                    i64::from(bx).abs_diff(i64::from(pos[0])) <= radius as u64
                        && i64::from(by).abs_diff(i64::from(pos[1])) <= radius as u64
                        && i64::from(bz).abs_diff(i64::from(pos[2])) <= radius as u64
                });
                if near {
                    hits.push(record.id());
                }
            }
        }
        hits.sort();
        hits
    }

    /// Iterates over all jar records whose outside world equals `world`.
    pub fn jars_in_world<'a>(&'a self, world: &'a str) -> impl Iterator<Item = &'a JarRecord> + 'a {
        self.records.values().filter(move |r| r.world() == world)
    }

    /// Iterates over all jar records in deterministic UUID string order.
    ///
    /// Java: `JarRepository.all`.
    pub fn all(&self) -> impl Iterator<Item = &JarRecord> {
        self.records.values()
    }

    /// Number of valid jar records stored.
    #[must_use]
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether no valid jar records are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Iterates over all jar records that currently have a portal.
    ///
    /// Java: `JarRepository.withPortals`.
    pub fn with_portals(&self) -> impl Iterator<Item = &JarRecord> {
        self.portal_ids
            .iter()
            .filter_map(|id| self.records.get(id))
    }

    /// Returns the custom name for `id`, if set.
    ///
    /// Java: `JarRepository.name`.
    #[must_use]
    pub fn name(&self, id: JarId) -> Option<&str> {
        self.records.get(&id).and_then(JarRecord::name)
    }

    /// Updates the custom name for `id`.
    ///
    /// Blank/whitespace-only strings clear the name (`None`); non-blank strings are kept verbatim
    /// without trimming. Does not set `dirty` if the record does not exist or the name is unchanged.
    ///
    /// Java: `JarRepository.rename` (dirty flag suppressed on no-op per plan R6 #6).
    pub fn rename(&mut self, id: JarId, name: Option<&str>) -> bool {
        let Some(existing) = self.records.get(&id) else {
            return false;
        };
        let stored: Option<String> = match name {
            None => None,
            Some(s) if s.trim().is_empty() => None,
            Some(s) => Some(s.to_owned()),
        };
        if existing.name() == stored.as_deref() {
            return false;
        }
        if let Ok(updated) = existing.with_name(stored) {
            self.records.insert(id, updated);
            self.dirty = true;
            return true;
        }
        false
    }

    /// Finds the first jar whose custom name matches `name` case-insensitively.
    ///
    /// Java: `JarRepository.byName`.
    #[must_use]
    pub fn by_name(&self, name: &str) -> Option<&JarRecord> {
        self.records.values().find(|r| {
            r.name()
                .is_some_and(|n| cmp_case_insensitive(n, name) == Ordering::Equal)
        })
    }

    /// Returns all non-null jar custom names (duplicates kept).
    ///
    /// Java: `JarRepository.names`.
    #[must_use]
    pub fn names(&self) -> Vec<&str> {
        self.records.values().filter_map(JarRecord::name).collect()
    }

    /// Returns the last holder player id for `id`, if set.
    ///
    /// Java: `JarRepository.lastHolder`.
    #[must_use]
    pub fn last_holder(&self, id: JarId) -> Option<PlayerId> {
        self.records.get(&id).and_then(JarRecord::last_holder)
    }

    /// Sets or clears the last holder for `id`. Does not set `dirty` on no-op.
    ///
    /// Java: `JarRepository.setLastHolder` (dirty flag suppressed on no-op per plan R6 #6).
    pub fn set_last_holder(&mut self, id: JarId, player: Option<PlayerId>) -> bool {
        let Some(existing) = self.records.get(&id) else {
            return false;
        };
        if existing.last_holder() == player {
            return false;
        }
        if let Ok(updated) = existing.with_last_holder(player) {
            self.records.insert(id, updated);
            self.dirty = true;
            return true;
        }
        false
    }

    /// Item epoch of a jar (`None` for an unknown id). See [`JarRecord::epoch`].
    #[must_use]
    pub fn epoch(&self, id: JarId) -> Option<u32> {
        self.records.get(&id).map(JarRecord::epoch)
    }

    /// Raises the item epoch of `id` by one and returns the new value (`None` for an unknown
    /// id or when the epoch is exhausted). Every jar item made before the call becomes stale.
    pub fn bump_epoch(&mut self, id: JarId) -> Option<u32> {
        let existing = self.records.get(&id)?;
        let next = existing.epoch().checked_add(1)?;
        let updated = existing.clone().with_epoch(next);
        // Metadata only (no geometry or index change), like `set_last_holder`.
        self.records.insert(id, updated);
        self.dirty = true;
        Some(next)
    }

    /// Returns the saved interior respawn point for `id`, if set.
    ///
    /// Java: `JarRepository.respawn`.
    #[must_use]
    pub fn respawn(&self, id: JarId) -> Option<RespawnPoint> {
        self.records.get(&id).and_then(JarRecord::respawn)
    }

    /// Sets the interior respawn point for `id`. Does not set `dirty` on no-op.
    ///
    /// Java: `JarRepository.setRespawn` (dirty flag suppressed on no-op per plan R6 #6).
    pub fn set_respawn(&mut self, id: JarId, point: RespawnPoint) -> bool {
        let Some(existing) = self.records.get(&id) else {
            return false;
        };
        if existing.respawn() == Some(point) {
            return false;
        }
        if let Ok(updated) = existing.with_respawn(Some(point)) {
            self.records.insert(id, updated);
            self.dirty = true;
            return true;
        }
        false
    }

    /// Raw JSON values of invalid individual records quarantined during load.
    #[must_use]
    pub fn quarantined(&self) -> &[Value] {
        &self.quarantined
    }

    fn intern_world(&mut self, world: &str) -> u32 {
        if let Some(&id) = self.world_ids.get(world) {
            return id;
        }
        let id = self.next_world_id;
        self.next_world_id = self.next_world_id.wrapping_add(1);
        self.world_ids.insert(world.to_owned(), id);
        id
    }

    fn store_internal(&mut self, record: JarRecord) {
        let id = record.id();
        if let Some(old) = self.records.get(&id).cloned() {
            if self.cell_index.get(&old.cell()) == Some(&id) {
                self.cell_index.remove(&old.cell());
            }
            self.remove_footprint(&old);
            self.remove_portal_chunks(&old);
            self.remove_viewer_chunks(&old);
        }
        if record.has_portal() {
            self.portal_ids.insert(id);
        } else {
            self.portal_ids.remove(&id);
        }
        self.cell_index.insert(record.cell(), id);
        self.add_footprint(&record);
        self.add_portal_chunks(&record);
        self.add_viewer_chunks(&record);
        self.records.insert(id, record);
    }

    fn add_portal_chunks(&mut self, record: &JarRecord) {
        if !(record.placed() && record.has_portal()) {
            return;
        }
        let world_id = self.intern_world(record.world());
        self.portal_chunks
            .add(world_id, portal_chunk_range(record), record.id());
    }

    fn remove_portal_chunks(&mut self, record: &JarRecord) {
        if !(record.placed() && record.has_portal()) {
            return;
        }
        let Some(&world_id) = self.world_ids.get(record.world()) else {
            return;
        };
        self.portal_chunks
            .remove(world_id, portal_chunk_range(record), record.id());
    }

    fn add_viewer_chunks(&mut self, record: &JarRecord) {
        if !record.placed() {
            return;
        }
        let world_id = self.intern_world(record.world());
        let range = viewer_chunk_range(record, self.viewer_radius);
        self.viewer_chunks.add(world_id, range, record.id());
    }

    fn remove_viewer_chunks(&mut self, record: &JarRecord) {
        if !record.placed() {
            return;
        }
        let Some(&world_id) = self.world_ids.get(record.world()) else {
            return;
        };
        let range = viewer_chunk_range(record, self.viewer_radius);
        self.viewer_chunks.remove(world_id, range, record.id());
    }

    // ---- Plan 09: exterior-preview viewer index ------------------------------------------

    /// Radius the viewer index is built for.
    #[must_use]
    pub const fn viewer_radius(&self) -> f64 {
        self.viewer_radius
    }

    /// Sets the exterior viewer distance and rebuilds the viewer index when it changed.
    pub fn set_viewer_radius(&mut self, radius: f64) {
        let radius = if radius.is_finite() { radius.clamp(0.5, MAX_VIEWER_RADIUS) } else { DEFAULT_VIEWER_RADIUS };
        if (radius - self.viewer_radius).abs() < f64::EPSILON {
            return;
        }
        self.viewer_radius = radius;
        self.viewer_chunks = ChunkIndex::default();
        let records: Vec<JarRecord> = self.records.values().filter(|r| r.placed()).cloned().collect();
        for record in &records {
            self.add_viewer_chunks(record);
        }
    }

    /// Placed jars whose exterior-viewer box overlaps chunk `(cx, cz)` of `world`: the candidates
    /// for a player standing in that chunk (usually empty or a single id).
    #[must_use]
    pub fn viewer_jars_in_chunk(&self, world: &str, cx: i32, cz: i32) -> &[JarId] {
        match self.world_ids.get(world) {
            Some(&world_id) => self.viewer_chunks.get(world_id, cx, cz),
            None => &[],
        }
    }

    /// Recomputes the viewer index from the records and compares it to the maintained one.
    #[must_use]
    pub fn viewer_index_is_consistent(&self) -> bool {
        let mut expected: HashMap<(u32, i32, i32), Vec<JarId>> = HashMap::new();
        for record in self.records.values() {
            if !record.placed() {
                continue;
            }
            let Some(&world_id) = self.world_ids.get(record.world()) else {
                return false;
            };
            let (cx0, cz0, cx1, cz1) = viewer_chunk_range(record, self.viewer_radius);
            for cx in cx0..=cx1 {
                for cz in cz0..=cz1 {
                    expected.entry((world_id, cx, cz)).or_default().push(record.id());
                }
            }
        }
        expected_matches(&expected, &self.viewer_chunks)
    }

    fn add_footprint(&mut self, record: &JarRecord) {
        if !record.placed() {
            return;
        }
        let world_id = self.intern_world(record.world());
        let id = record.id();
        for &cell in record.outside_assembly().cells() {
            let key = (
                world_id,
                record.x().wrapping_add(cell.x),
                record.y().wrapping_add(cell.y),
                record.z().wrapping_add(cell.z),
            );
            self.footprint
                .entry(key)
                .and_modify(|e| e.insert(id))
                .or_insert(FootprintEntry::One(id));
        }
    }

    fn remove_footprint(&mut self, record: &JarRecord) {
        if !record.placed() {
            return;
        }
        let Some(&world_id) = self.world_ids.get(record.world()) else {
            return;
        };
        let id = record.id();
        for &cell in record.outside_assembly().cells() {
            let key = (
                world_id,
                record.x().wrapping_add(cell.x),
                record.y().wrapping_add(cell.y),
                record.z().wrapping_add(cell.z),
            );
            let remove_key = self
                .footprint
                .get_mut(&key)
                .is_some_and(|entry| entry.remove(id));
            if remove_key {
                self.footprint.remove(&key);
            }
        }
    }
}

/// Default exterior viewer distance (`preview.exterior.viewer-distance`).
const DEFAULT_VIEWER_RADIUS: f64 = 6.0;
/// Largest radius the viewer index supports (a jar registers at most 64 chunks per axis).
const MAX_VIEWER_RADIUS: f64 = 256.0;

/// Spatial hash `(world id, chunk x, chunk z)` -> jar ids (portal index and viewer index).
#[derive(Clone, Debug, Default, PartialEq)]
struct ChunkIndex {
    map: HashMap<(u32, i32, i32), Vec<JarId>>,
}

impl ChunkIndex {
    /// Largest chunk span (per axis) a single jar may register; guards absurd ranges.
    const MAX_SPAN: i64 = 64;

    fn spans(range: (i32, i32, i32, i32)) -> bool {
        let span_x = i64::from(range.2) - i64::from(range.0);
        let span_z = i64::from(range.3) - i64::from(range.1);
        (0..=Self::MAX_SPAN).contains(&span_x) && (0..=Self::MAX_SPAN).contains(&span_z)
    }

    fn add(&mut self, world_id: u32, range: (i32, i32, i32, i32), id: JarId) {
        if !Self::spans(range) {
            return;
        }
        for cx in range.0..=range.2 {
            for cz in range.1..=range.3 {
                let list = self.map.entry((world_id, cx, cz)).or_default();
                if !list.contains(&id) {
                    list.push(id);
                }
            }
        }
    }

    fn remove(&mut self, world_id: u32, range: (i32, i32, i32, i32), id: JarId) {
        if !Self::spans(range) {
            return;
        }
        for cx in range.0..=range.2 {
            for cz in range.1..=range.3 {
                let key = (world_id, cx, cz);
                let empty = self.map.get_mut(&key).is_some_and(|list| {
                    list.retain(|x| *x != id);
                    list.is_empty()
                });
                if empty {
                    self.map.remove(&key);
                }
            }
        }
    }

    fn get(&self, world_id: u32, cx: i32, cz: i32) -> &[JarId] {
        self.map.get(&(world_id, cx, cz)).map_or(&[], Vec::as_slice)
    }
}

/// Whether `index` holds exactly `expected` (order of ids ignored).
fn expected_matches(expected: &HashMap<(u32, i32, i32), Vec<JarId>>, index: &ChunkIndex) -> bool {
    if expected.len() != index.map.len() {
        return false;
    }
    expected.iter().all(|(key, ids)| {
        index.map.get(key).is_some_and(|have| {
            let mut a = have.clone();
            let mut b = ids.clone();
            a.sort();
            b.sort();
            a == b
        })
    })
}

/// Chunk range overlapped by the exterior viewer box `center +- r` of `record` (Plan 09 A5).
fn viewer_chunk_range(record: &JarRecord, radius: f64) -> (i32, i32, i32, i32) {
    crate::preview::viewer::viewer_chunk_range(record.outside_center(), radius)
}

/// Chunk range overlapped by the exterior scan box of `record` (spatial hash key set).
fn portal_chunk_range(record: &JarRecord) -> (i32, i32, i32, i32) {
    crate::transfer::exterior_scan_chunks(
        record.outside_origin(),
        record.outside_assembly().width(),
        record.outside_assembly().height(),
        record.outside_assembly().depth(),
    )
}

fn extract_readable_cell(value: &Value) -> Option<i32> {
    value
        .as_object()?
        .get("cell")?
        .as_i64()
        .and_then(|n| i32::try_from(n).ok())
}

fn parse_i32_field(obj: &Map<String, Value>, key: &str) -> Result<Option<i32>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_i64()
            .and_then(|n| i32::try_from(n).ok())
            .map(Some)
            .ok_or_else(|| format!("invalid integer field '{key}'")),
    }
}

fn parse_required_i32(obj: &Map<String, Value>, key: &str) -> Result<i32, String> {
    parse_i32_field(obj, key)?.ok_or_else(|| format!("missing required integer field '{key}'"))
}

fn parse_jar_record(value: &Value) -> Result<JarRecord, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "record entry is not a JSON object".to_owned())?;

    let id_str = obj
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing required string field 'id'".to_owned())?;
    let id = JarId::parse(id_str).ok_or_else(|| format!("invalid jar id '{id_str}'"))?;

    let owner = match obj.get("owner") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let s = v
                .as_str()
                .ok_or_else(|| "field 'owner' must be a UUID string or null".to_owned())?;
            let parsed =
                PlayerId::parse(s).ok_or_else(|| format!("invalid owner UUID '{s}'"))?;
            Some(parsed)
        }
    };

    let world = obj
        .get("world")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing required string field 'world'".to_owned())
        .map(crate::world_key::canonical)?;

    let x = parse_i32_field(obj, "x")?.unwrap_or(0);
    let y = parse_i32_field(obj, "y")?.unwrap_or(0);
    let z = parse_i32_field(obj, "z")?.unwrap_or(0);

    let cell = parse_required_i32(obj, "cell")?;
    let scale = parse_required_i32(obj, "scale")?;

    let parts_arr = obj
        .get("parts")
        .and_then(Value::as_array)
        .ok_or_else(|| "missing required array field 'parts'".to_owned())?;
    if parts_arr.is_empty() {
        return Err("A jar assembly needs at least one part".to_owned());
    }
    let mut parts = Vec::with_capacity(parts_arr.len());
    for part_val in parts_arr {
        let tuple = part_val
            .as_array()
            .ok_or_else(|| "each entry in 'parts' must be a 6-int array".to_owned())?;
        if tuple.len() != 6 {
            return Err(format!(
                "each entry in 'parts' must have 6 integers, got {}",
                tuple.len()
            ));
        }
        let mut nums = [0i32; 6];
        for (slot, elem) in nums.iter_mut().zip(tuple.iter()) {
            *slot = elem
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
                .ok_or_else(|| "part element must be a 32-bit integer".to_owned())?;
        }
        let part =
            JarPart::new(nums[0], nums[1], nums[2], nums[3], nums[4], nums[5])
                .map_err(|e| e.to_string())?;
        parts.push(part);
    }

    let assembly = JarAssembly::new(parts.clone()).map_err(|e| e.to_string())?;

    let door = match obj.get("door") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let s = v
                .as_str()
                .ok_or_else(|| "field 'door' must be a face name or null".to_owned())?;
            if s.eq_ignore_ascii_case("NONE") {
                None
            } else {
                let face =
                    Face::from_name(s).ok_or_else(|| format!("unknown portal face '{s}'"))?;
                Some(face)
            }
        }
    };

    let has_door_x = obj.get("door_x").is_some_and(|v| !v.is_null());
    let has_door_y = obj.get("door_y").is_some_and(|v| !v.is_null());
    let has_door_z = obj.get("door_z").is_some_and(|v| !v.is_null());

    let (door_x, door_y, door_z) = if let Some(face) = door {
        if has_door_x || has_door_y || has_door_z {
            (
                parse_i32_field(obj, "door_x")?.unwrap_or(0),
                parse_i32_field(obj, "door_y")?.unwrap_or(0),
                parse_i32_field(obj, "door_z")?.unwrap_or(0),
            )
        } else {
            let default_cell = JarRecord::default_portal_cell(&assembly, Some(face))
                .map_err(|e| e.to_string())?;
            (default_cell.x(), default_cell.y(), default_cell.z())
        }
    } else {
        (
            parse_i32_field(obj, "door_x")?.unwrap_or(0),
            parse_i32_field(obj, "door_y")?.unwrap_or(0),
            parse_i32_field(obj, "door_z")?.unwrap_or(0),
        )
    };

    let placed = match obj.get("placed") {
        None | Some(Value::Null) => false,
        Some(v) => v
            .as_bool()
            .ok_or_else(|| "field 'placed' must be a boolean".to_owned())?,
    };

    let name = match obj.get("name") {
        None | Some(Value::Null) => None,
        Some(v) => Some(
            v.as_str()
                .ok_or_else(|| "field 'name' must be a string or null".to_owned())?
                .to_owned(),
        ),
    };

    let last_holder = match obj.get("last_holder") {
        None | Some(Value::Null) => None,
        Some(v) => v.as_str().and_then(PlayerId::parse),
    };

    let respawn = match obj.get("respawn") {
        None | Some(Value::Null) => None,
        Some(v) => Some(parse_respawn_point(v)?),
    };

    // Plan 12: the item epoch (absent in files written before it existed = 0).
    let epoch = match obj.get("epoch") {
        None | Some(Value::Null) => 0,
        Some(v) => v
            .as_u64()
            .and_then(|e| u32::try_from(e).ok())
            .ok_or_else(|| "field 'epoch' must be a non-negative 32-bit integer".to_owned())?,
    };

    // Plan 19: rotation (quarter turns, absent before 1.4.0 = 0) and front (absent = None).
    let rotation = match obj.get("rotation") {
        None | Some(Value::Null) => Rotation::IDENTITY,
        Some(v) => v
            .as_i64()
            .and_then(Rotation::from_persisted)
            .ok_or_else(|| "field 'rotation' must be an integer 0..=3".to_owned())?,
    };
    let front = match obj.get("front") {
        None | Some(Value::Null) => None,
        Some(v) => {
            let s = v
                .as_str()
                .ok_or_else(|| "field 'front' must be a face name or null".to_owned())?;
            let face = Face::from_name(s).ok_or_else(|| format!("unknown front face '{s}'"))?;
            if !face.is_horizontal() {
                return Err(format!("front face '{s}' must be horizontal"));
            }
            Some(face)
        }
    };

    JarRecord::new_with_meta(
        id,
        owner,
        world,
        x,
        y,
        z,
        door,
        door_x,
        door_y,
        door_z,
        cell,
        scale,
        parts,
        placed,
        name,
        last_holder,
        respawn,
    )
    .and_then(|r| r.with_epoch(epoch).with_rotation(rotation, front))
    .map_err(|e| e.to_string())
}

fn parse_respawn_point(val: &Value) -> Result<RespawnPoint, String> {
    let obj = val
        .as_object()
        .ok_or_else(|| "field 'respawn' must be an object".to_owned())?;
    let (x, y, z) = if let Some(pos) = obj.get("position").and_then(Value::as_array) {
        if pos.len() != 3 {
            return Err("respawn.position must have 3 numbers".to_owned());
        }
        let px = pos
            .first()
            .and_then(Value::as_f64)
            .ok_or_else(|| "respawn.position[0] must be a number".to_owned())?;
        let py = pos
            .get(1)
            .and_then(Value::as_f64)
            .ok_or_else(|| "respawn.position[1] must be a number".to_owned())?;
        let pz = pos
            .get(2)
            .and_then(Value::as_f64)
            .ok_or_else(|| "respawn.position[2] must be a number".to_owned())?;
        (px, py, pz)
    } else {
        let px = obj
            .get("x")
            .and_then(Value::as_f64)
            .ok_or_else(|| "respawn missing numeric position".to_owned())?;
        let py = obj.get("y").and_then(Value::as_f64).unwrap_or(0.0);
        let pz = obj.get("z").and_then(Value::as_f64).unwrap_or(0.0);
        (px, py, pz)
    };
    let yaw = obj.get("yaw").and_then(Value::as_f64).unwrap_or(0.0) as f32;
    let pitch = obj.get("pitch").and_then(Value::as_f64).unwrap_or(0.0) as f32;
    Ok(RespawnPoint::with_pitch(x, y, z, yaw, pitch))
}

/// Serializes one [`JarRecord`] exactly like an entry of `jars.json` (also used by
/// `pending_ops.json`, Plan 07 F).
#[must_use]
pub fn record_to_value(record: &JarRecord) -> Value {
    record_to_json(record)
}

/// Parses one [`JarRecord`] written by [`record_to_value`].
pub fn record_from_value(value: &Value) -> Result<JarRecord, String> {
    parse_jar_record(value)
}

fn record_to_json(record: &JarRecord) -> Value {
    let mut obj = Map::new();
    obj.insert("id".to_owned(), Value::String(record.id().to_string()));
    if let Some(owner) = record.owner() {
        obj.insert("owner".to_owned(), Value::String(owner.to_string()));
    }
    obj.insert("world".to_owned(), Value::String(record.world().to_owned()));
    obj.insert("x".to_owned(), Value::from(record.x()));
    obj.insert("y".to_owned(), Value::from(record.y()));
    obj.insert("z".to_owned(), Value::from(record.z()));
    match record.interior_door_face() {
        Some(face) => {
            obj.insert("door".to_owned(), Value::String(face.name().to_owned()));
        }
        None => {
            obj.insert("door".to_owned(), Value::Null);
        }
    }
    obj.insert("door_x".to_owned(), Value::from(record.interior_door_x()));
    obj.insert("door_y".to_owned(), Value::from(record.interior_door_y()));
    obj.insert("door_z".to_owned(), Value::from(record.interior_door_z()));
    obj.insert("cell".to_owned(), Value::from(record.cell()));
    obj.insert("scale".to_owned(), Value::from(record.scale()));

    let parts_json: Vec<Value> = record
        .interior_parts()
        .iter()
        .map(|p| {
            Value::Array(vec![
                Value::from(p.x()),
                Value::from(p.y()),
                Value::from(p.z()),
                Value::from(p.width()),
                Value::from(p.height()),
                Value::from(p.depth()),
            ])
        })
        .collect();
    obj.insert("parts".to_owned(), Value::Array(parts_json));
    obj.insert("placed".to_owned(), Value::from(record.placed()));

    if let Some(name) = record.name() {
        obj.insert("name".to_owned(), Value::String(name.to_owned()));
    }
    if let Some(holder) = record.last_holder() {
        obj.insert(
            "last_holder".to_owned(),
            Value::String(holder.to_string()),
        );
    }
    if record.epoch() > 0 {
        obj.insert("epoch".to_owned(), Value::from(record.epoch()));
    }
    // Plan 19: written only when not the default, so unturned jars keep the 1.3.0 bytes.
    if !record.rotation().is_identity() {
        obj.insert("rotation".to_owned(), Value::from(record.rotation().quarter_turns()));
    }
    if let Some(front) = record.front() {
        obj.insert("front".to_owned(), Value::String(front.name().to_owned()));
    }
    if let Some(respawn) = record.respawn() {
        let mut r = Map::new();
        r.insert(
            "position".to_owned(),
            Value::Array(vec![
                Value::from(respawn.x()),
                Value::from(respawn.y()),
                Value::from(respawn.z()),
            ]),
        );
        r.insert("yaw".to_owned(), Value::from(f64::from(respawn.yaw())));
        r.insert("pitch".to_owned(), Value::from(f64::from(respawn.pitch())));
        obj.insert("respawn".to_owned(), Value::Object(r));
    }

    Value::Object(obj)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::planner::CombinationPlanner;

    fn jid(n: u128) -> JarId {
        JarId::from_u128(n)
    }

    fn pid(n: u128) -> PlayerId {
        PlayerId::from_u128(n)
    }

    fn epoch_test_repo() -> (JarRepository, JarId) {
        let mut repo = JarRepository::empty();
        let id = JarId::from_u128(0xe90c);
        repo.create(id, Some(pid(1)), "world|minecraft:overworld", 1, 64, 2, Face::East, 32, &JarAssembly::single())
            .unwrap();
        (repo, id)
    }

    #[test]
    fn epoch_starts_at_zero_bumps_and_survives_every_derived_record() {
        let (mut repo, id) = epoch_test_repo();
        assert_eq!(repo.epoch(id), Some(0));
        assert_eq!(repo.epoch(JarId::from_u128(1)), None);
        assert_eq!(repo.bump_epoch(JarId::from_u128(1)), None);
        assert_eq!(repo.bump_epoch(id), Some(1));
        assert_eq!(repo.bump_epoch(id), Some(2));
        assert!(repo.take_dirty());
        let rec = repo.by_id(id).unwrap().clone();
        assert_eq!(rec.epoch(), 2);
        // Every `with_*` / pickup / move keeps the epoch.
        assert_eq!(rec.picked_up().unwrap().epoch(), 2);
        assert_eq!(rec.moved_to("world|minecraft:overworld", 5, 64, 5, Rotation::IDENTITY).unwrap().epoch(), 2);
        assert_eq!(rec.with_name(Some("x".to_owned())).unwrap().epoch(), 2);
        assert_eq!(rec.with_last_holder(Some(pid(4))).unwrap().epoch(), 2);
        assert_eq!(rec.without_portal().unwrap().epoch(), 2);
        assert_eq!(rec.with_respawn(None).unwrap().epoch(), 2);
        assert_eq!(rec.with_portal(0, 0, 0, Some(Face::North)).unwrap().epoch(), 2);
    }

    #[test]
    fn put_never_lowers_the_epoch() {
        let (mut repo, id) = epoch_test_repo();
        let before_recall = repo.by_id(id).unwrap().clone();
        assert_eq!(repo.bump_epoch(id), Some(1));
        // A record built from a copy read before the recall (a pickup that raced it).
        repo.put(before_recall.picked_up().unwrap());
        assert_eq!(repo.epoch(id), Some(1));
        assert!(!repo.by_id(id).unwrap().placed());
        // A higher epoch is accepted.
        repo.put(repo.by_id(id).unwrap().clone().with_epoch(4));
        assert_eq!(repo.epoch(id), Some(4));
    }

    #[test]
    fn epoch_json_is_backward_compatible() {
        let (mut repo, id) = epoch_test_repo();
        // Epoch 0 is not written: files stay identical to the ones from before plan 12.
        assert!(!repo.to_json().contains("epoch"));
        repo.bump_epoch(id);
        let json = repo.to_json();
        assert!(json.contains("\"epoch\": 1"), "{json}");
        let loaded = JarRepository::from_json(&json).unwrap().repo;
        assert_eq!(loaded.epoch(id), Some(1));
        // A file without the key loads as epoch 0.
        let old = JarRepository::from_json(&JarRepository::empty().to_json()).unwrap().repo;
        assert_eq!(old.len(), 0);
        let (plain, pid_) = epoch_test_repo();
        assert_eq!(JarRepository::from_json(&plain.to_json()).unwrap().repo.epoch(pid_), Some(0));
    }

    /// Plan 19 row 4: a `jars.json` exactly as 1.3.0 writes it (version 1, no `rotation`, no
    /// `front`): an L-shaped placed jar and a carried single jar.
    const FIXTURE_1_3_0: &str = r#"{
  "version": 1,
  "next_cell": 2,
  "jars": [
    {
      "id": "00000000-0000-0000-0000-000000000001",
      "world": "minecraft:overworld",
      "x": 10, "y": 64, "z": -3,
      "door": "SOUTH", "door_x": 1, "door_y": 0, "door_z": 0,
      "cell": 0, "scale": 16,
      "parts": [[0, 0, 0, 2, 1, 1], [0, 0, 1, 1, 1, 1]],
      "placed": true
    },
    {
      "id": "00000000-0000-0000-0000-000000000002",
      "world": "minecraft:overworld",
      "x": 0, "y": 70, "z": 0,
      "door": "EAST", "door_x": 0, "door_y": 0, "door_z": 0,
      "cell": 1, "scale": 16,
      "parts": [[0, 0, 0, 1, 1, 1]],
      "placed": false
    }
  ]
}"#;

    #[test]
    fn a_1_3_0_file_loads_unturned_without_a_front_and_saves_unchanged() {
        use crate::rotation::Rotation;
        let loaded = JarRepository::from_json(FIXTURE_1_3_0).expect("1.3.0 file");
        assert!(loaded.skipped.is_empty(), "{:?}", loaded.skipped);
        let repo = loaded.repo;
        let l = repo.by_id(JarId::from_u128(1)).expect("L jar");
        assert_eq!(l.rotation(), Rotation::IDENTITY);
        assert_eq!(l.front(), None);
        // Both frames coincide: the outside geometry is the interior geometry of 1.3.0.
        assert_eq!(l.outside_assembly(), l.interior_assembly());
        assert_eq!(l.outside_door_face(), Some(Face::South));
        let c = l.interior_door_cell();
        assert_eq!(l.outside_door_block(), Some([10 + c.x(), 64 + c.y(), -3 + c.z()]));
        // Written back as version 1 without any plan-19 key.
        let out = repo.to_json();
        assert!(out.contains("\"version\": 1"), "{out}");
        assert!(!out.contains("rotation") && !out.contains("front"), "{out}");
        let again = JarRepository::from_json(&out).expect("reload").repo;
        assert_eq!(again.to_json(), out);
    }

    #[test]
    fn a_turned_jar_writes_version_2_and_round_trips_rotation_and_front() {
        use crate::rotation::Rotation;
        let mut repo = JarRepository::from_json(FIXTURE_1_3_0).expect("fixture").repo;
        let id = JarId::from_u128(1);
        let turned = repo
            .by_id(id)
            .cloned()
            .expect("jar")
            .with_rotation(Rotation::from_quarter_turns(1), Some(Face::West))
            .expect("turn");
        repo.put(turned);
        let out = repo.to_json();
        assert!(out.contains("\"version\": 2"), "{out}");
        assert!(out.contains("\"rotation\": 1") && out.contains("\"front\": \"WEST\""), "{out}");
        let back = JarRepository::from_json(&out).expect("v2").repo;
        let r = back.by_id(id).expect("jar");
        assert_eq!((r.rotation(), r.front()), (Rotation::from_quarter_turns(1), Some(Face::West)));
        // The stored portal stays in the interior frame; outside it is R(door).
        assert_eq!(r.interior_door_face(), Some(Face::South));
        assert_eq!(r.outside_door_face(), Some(Face::West));
        assert_eq!(back.to_json(), out);
        // A front alone (new jar, q = 0) keeps version 1: 1.3.0 reads it and ignores the key.
        let mut fresh = JarRepository::empty();
        fresh
            .create(JarId::from_u128(9), None, "minecraft:overworld", 0, 64, 0, Face::North, 16, &JarAssembly::single())
            .expect("create");
        let text = fresh.to_json();
        assert!(text.contains("\"version\": 1") && text.contains("\"front\": \"NORTH\""), "{text}");
        // Bad values are rejected per record (quarantined), never guessed.
        let bad = out.replace("\"rotation\": 1", "\"rotation\": 7");
        assert_eq!(JarRepository::from_json(&bad).expect("file").skipped.len(), 1);
        let up = out.replace("\"front\": \"WEST\"", "\"front\": \"UP\"");
        assert_eq!(JarRepository::from_json(&up).expect("file").skipped.len(), 1);
    }

    #[test]
    fn json_round_trip_covers_single_multipart_portalless_named_carried_and_placed() {
        let mut repo = JarRepository::empty();
        // 1. Single-cell placed, named, with last_holder and respawn
        let r1 = repo
            .create(
                JarId::parse("5b0c2d0e-6a51-4f0b-9c3e-2f6a1d7e8b90").unwrap(),
                Some(pid(1)),
                "world|minecraft:overworld",
                104,
                71,
                -238,
                Face::East,
                32,
                &JarAssembly::single(),
            )
            .unwrap();
        assert!(repo.rename(r1.id(), Some("Base")));
        assert!(repo.set_last_holder(r1.id(), Some(pid(2))));
        assert!(repo.set_respawn(r1.id(), RespawnPoint::new(12.5, 65.0, 40.5, 90.0)));

        // 2. Multi-part placed with portal
        let multi = JarAssembly::new(vec![
            JarPart::new(0, 0, 0, 1, 1, 1).unwrap(),
            JarPart::new(1, 0, 0, 1, 2, 1).unwrap(),
        ])
        .unwrap();
        let _r2 = repo
            .create(
                JarId::parse("0f8fad5b-d9cb-469f-a165-70867728950e").unwrap(),
                None,
                "world_nether",
                0,
                64,
                0,
                Face::North,
                64,
                &multi,
            )
            .unwrap();

        // 3. Portal-less carried jar
        let _r3 = repo
            .create_carried(
                JarId::parse("9a1e7c44-3d2b-4c7e-8f10-b6d5a4c3e2f1").unwrap(),
                Some(pid(3)),
                "world_the_end",
                5,
                80,
                -10,
                None,
                0,
                0,
                0,
                16,
                &JarAssembly::single(),
            )
            .unwrap();

        let json = repo.to_json();
        assert!(json.ends_with('\n'));
        // Deterministic ordering: 0f8f... before 5b0c... before 9a1e...
        let pos0 = json.find("0f8fad5b-d9cb-469f-a165-70867728950e").unwrap();
        let pos1 = json.find("5b0c2d0e-6a51-4f0b-9c3e-2f6a1d7e8b90").unwrap();
        let pos2 = json.find("9a1e7c44-3d2b-4c7e-8f10-b6d5a4c3e2f1").unwrap();
        assert!(pos0 < pos1 && pos1 < pos2);

        let loaded = JarRepository::from_json(&json).unwrap();
        assert!(loaded.skipped.is_empty());
        assert!(!loaded.repo.is_dirty());
        assert_eq!(loaded.repo.next_cell(), 3);
        assert_eq!(loaded.repo.len(), 3);
        assert_eq!(loaded.repo.with_portals().count(), 2);
        assert_eq!(loaded.repo.to_json(), json);
        assert_eq!(
            loaded.repo.placed_at("world|minecraft:overworld", 104, 71, -238).map(JarRecord::id),
            Some(r1.id())
        );
        assert_eq!(
            loaded.repo.placed_at("world_nether", 1, 65, 0).map(JarRecord::scale),
            Some(64)
        );
        assert!(loaded.repo.placed_at("world_the_end", 5, 80, -10).is_none());
        assert_eq!(loaded.repo.jars_in_world("world|minecraft:overworld").count(), 1);
    }

    #[test]
    fn corrupt_top_level_json_returns_error() {
        assert!(matches!(
            JarRepository::from_json("{not json"),
            Err(CoreError::Parse(_))
        ));
        assert!(matches!(
            JarRepository::from_json("[]"),
            Err(CoreError::Parse(_))
        ));
        assert!(matches!(
            JarRepository::from_json(r#"{"next_cell": 0, "jars": []}"#),
            Err(CoreError::Parse(_))
        ));
        assert!(matches!(
            JarRepository::from_json(r#"{"version": 3, "next_cell": 0, "jars": []}"#),
            Err(CoreError::Parse(_))
        ));
        assert!(matches!(
            JarRepository::from_json(r#"{"version": 0, "next_cell": 0, "jars": []}"#),
            Err(CoreError::Parse(_))
        ));
    }

    #[test]
    fn invalid_individual_records_are_quarantined_and_reserve_next_cell() {
        let input = r#"{
            "version": 1,
            "next_cell": 2,
            "jars": [
                {
                    "id": "5b0c2d0e-6a51-4f0b-9c3e-2f6a1d7e8b90",
                    "world": "world|minecraft:overworld",
                    "cell": 4,
                    "scale": 32,
                    "parts": [[0, 0, 0, 1, 1, 1]],
                    "placed": true,
                    "unknown_extra": "ignored"
                },
                {
                    "id": "9a1e7c44-3d2b-4c7e-8f10-b6d5a4c3e2f1",
                    "world": "world|minecraft:overworld",
                    "cell": 10,
                    "parts": [[0, 0, 0, 1, 1, 1]]
                },
                {
                    "id": "not-a-uuid",
                    "world": "world|minecraft:overworld",
                    "cell": 7,
                    "scale": 32,
                    "parts": [[0, 0, 0, 1, 1, 1]]
                }
            ]
        }"#;
        let outcome = JarRepository::from_json(input).unwrap();
        assert_eq!(outcome.repo.len(), 1);
        // Missing scale (no legacy 60!) and bad UUID are both skipped & quarantined
        assert_eq!(outcome.skipped.len(), 2);
        assert_eq!(outcome.repo.quarantined().len(), 2);
        // next_cell = max(2, 4+1, 10+1, 7+1) = 11
        assert_eq!(outcome.repo.next_cell(), 11);

        // Quarantined records are written back verbatim and survive reload
        let reserialized = outcome.repo.to_json();
        let reloaded = JarRepository::from_json(&reserialized).unwrap();
        assert_eq!(reloaded.repo.quarantined(), outcome.repo.quarantined());
        assert_eq!(reloaded.repo.next_cell(), 11);
    }

    #[test]
    fn dirty_flag_ignores_noop_mutations() {
        let mut repo = JarRepository::empty();
        assert!(!repo.take_dirty());

        let rec = repo
            .create(
                jid(1),
                Some(pid(1)),
                "world|minecraft:overworld",
                0,
                64,
                0,
                Face::North,
                32,
                &JarAssembly::single(),
            )
            .unwrap();
        assert!(repo.take_dirty());
        assert!(!repo.take_dirty());

        // put identical record -> not dirty
        repo.put(rec.clone());
        assert!(!repo.take_dirty());

        // rename to same (None / blank) -> not dirty
        assert!(!repo.rename(rec.id(), None));
        assert!(!repo.rename(rec.id(), Some("   ")));
        assert!(!repo.take_dirty());

        // rename to new name -> dirty; same name again -> not dirty
        assert!(repo.rename(rec.id(), Some("Home")));
        assert!(repo.take_dirty());
        assert!(!repo.rename(rec.id(), Some("Home")));
        assert!(!repo.take_dirty());

        // set_last_holder same -> not dirty; new -> dirty; same again -> not dirty
        assert!(!repo.set_last_holder(rec.id(), None));
        assert!(!repo.take_dirty());
        assert!(repo.set_last_holder(rec.id(), Some(pid(9))));
        assert!(repo.take_dirty());
        assert!(!repo.set_last_holder(rec.id(), Some(pid(9))));
        assert!(!repo.take_dirty());

        // set_respawn new -> dirty; same -> not dirty
        let pt = RespawnPoint::new(1.0, 2.0, 3.0, 45.0);
        assert!(repo.set_respawn(rec.id(), pt));
        assert!(repo.take_dirty());
        assert!(!repo.set_respawn(rec.id(), pt));
        assert!(!repo.take_dirty());

        // remove nonexistent -> not dirty
        assert!(repo.remove(jid(999)).is_none());
        assert!(!repo.take_dirty());
        assert!(repo.remove(rec.id()).is_some());
        assert!(repo.take_dirty());
    }

    // Spec §17 #22: Cell indices are never reused; createCarried/replaceInNewCell consume index
    // even if JarRecord construction fails, while create validates defaultPortalCell first
    #[test]
    fn quirk_cell_allocation_consumed_on_failed_carried_and_replace_not_create() {
        let mut repo = JarRepository::empty();
        // create with Face::Up fails in default_portal_cell BEFORE allocate_cell
        assert!(repo
            .create(
                jid(1),
                None,
                "world|minecraft:overworld",
                0,
                64,
                0,
                Face::Up,
                32,
                &JarAssembly::single()
            )
            .is_err());
        assert_eq!(repo.next_cell(), 0);

        // create_carried with Face::Up consumes cell 0 before JarRecord::new fails
        assert!(repo
            .create_carried(
                jid(1),
                None,
                "world|minecraft:overworld",
                0,
                64,
                0,
                Some(Face::Up),
                0,
                0,
                0,
                32,
                &JarAssembly::single()
            )
            .is_err());
        assert_eq!(repo.next_cell(), 1);
        assert!(repo.is_empty());

        let ok = repo
            .create(
                jid(2),
                None,
                "world|minecraft:overworld",
                0,
                64,
                0,
                Face::North,
                32,
                &JarAssembly::single(),
            )
            .unwrap();
        assert_eq!(ok.cell(), 1);
        assert_eq!(repo.next_cell(), 2);

        // replace_in_new_cell with invalid portal consumes cell 2 before failing
        assert!(repo
            .replace_in_new_cell(
                &ok,
                "world|minecraft:overworld",
                0,
                64,
                0,
                Some(Face::Down),
                0,
                0,
                0,
                &JarAssembly::single(),
                true
            )
            .is_err());
        assert_eq!(repo.next_cell(), 3);

        // remove does not reuse cell index
        repo.remove(ok.id());
        assert_eq!(repo.next_cell(), 3);
    }

    // Spec §17 #23: replaceInNewCell keeps id, owner, scale, and metadata
    #[test]
    fn quirk_replace_in_new_cell_keeps_identity_and_metadata() {
        let mut repo = JarRepository::empty();
        let old = repo
            .create(
                jid(7),
                Some(pid(11)),
                "world|minecraft:overworld",
                10,
                64,
                10,
                Face::North,
                48,
                &JarAssembly::single(),
            )
            .unwrap();
        repo.rename(old.id(), Some("Workshop"));
        repo.set_last_holder(old.id(), Some(pid(22)));
        let pt = RespawnPoint::new(5.5, 66.0, 5.5, 180.0);
        repo.set_respawn(old.id(), pt);

        let replaced = repo
            .replace_in_new_cell(
                &old,
                "world|minecraft:overworld",
                10,
                64,
                10,
                Some(Face::North),
                0,
                0,
                0,
                &JarAssembly::rectangle(2, 1).unwrap(),
                true,
            )
            .unwrap();
        assert_eq!(replaced.id(), old.id());
        assert_eq!(replaced.owner(), Some(pid(11)));
        assert_eq!(replaced.scale(), 48);
        assert_eq!(replaced.cell(), 1);
        assert_eq!(replaced.name(), Some("Workshop"));
        assert_eq!(replaced.last_holder(), Some(pid(22)));
        assert_eq!(replaced.respawn(), Some(pt));
    }

    // Spec §17 #25: byName is case-insensitive, names not trimmed, blank stored as None by rename
    // while blank loaded from file is kept as-is
    #[test]
    fn quirk_repo_name_case_insensitive_untrimmed_blank_handling() {
        let mut repo = JarRepository::empty();
        let rec = repo
            .create(
                jid(1),
                None,
                "world|minecraft:overworld",
                0,
                64,
                0,
                Face::North,
                32,
                &JarAssembly::single(),
            )
            .unwrap();
        repo.rename(rec.id(), Some("  My Jar  "));
        assert_eq!(repo.name(rec.id()), Some("  My Jar  "));
        assert_eq!(repo.by_name("  my jar  ").map(JarRecord::id), Some(rec.id()));
        assert_eq!(repo.names(), vec!["  My Jar  "]);

        repo.rename(rec.id(), Some("   "));
        assert_eq!(repo.name(rec.id()), None);

        // Blank name already in file is loaded as-is
        let blank_json = r#"{
            "version": 1,
            "next_cell": 1,
            "jars": [{
                "id": "5b0c2d0e-6a51-4f0b-9c3e-2f6a1d7e8b90",
                "world": "world|minecraft:overworld",
                "cell": 0,
                "scale": 32,
                "parts": [[0, 0, 0, 1, 1, 1]],
                "placed": false,
                "name": "   "
            }]
        }"#;
        let loaded = JarRepository::from_json(blank_json).unwrap();
        assert_eq!(
            loaded
                .repo
                .name(JarId::parse("5b0c2d0e-6a51-4f0b-9c3e-2f6a1d7e8b90").unwrap()),
            Some("   ")
        );
    }

    // Plan R6 #7: 500 pseudo-random mutations verifying O(1) footprint index against brute-force scan
    #[test]
    fn footprint_index_fuzz_matches_brute_force_across_500_mutations() {
        struct XorShift64(u64);
        impl XorShift64 {
            fn next(&mut self) -> u64 {
                let mut x = self.0;
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                self.0 = x;
                x
            }
            fn range(&mut self, bound: usize) -> usize {
                (self.next() as usize) % bound
            }
        }

        let mut rng = XorShift64(0x9e37_79b9_7f4a_7c15);
        let mut repo = JarRepository::empty();
        let worlds = ["world|minecraft:overworld", "nether"];
        let mut next_id: u128 = 1;
        let mut active_ids: Vec<JarId> = Vec::new();

        for _step in 0..500 {
            let op = rng.range(6);
            match op {
                // Create placed single-cell or 2x1 jar
                0 => {
                    let id = JarId::from_u128(next_id);
                    next_id += 1;
                    let w = worlds[rng.range(worlds.len())];
                    let x = rng.range(4) as i32;
                    let y = rng.range(3) as i32;
                    let z = rng.range(4) as i32;
                    let asm = if rng.range(2) == 0 {
                        JarAssembly::single()
                    } else {
                        JarAssembly::rectangle(2, 1).unwrap()
                    };
                    let face = Face::HORIZONTAL[rng.range(4)];
                    let _ = repo.create(id, None, w, x, y, z, face, 32, &asm);
                    active_ids.push(id);
                }
                // Move or pick up an existing jar
                1 if !active_ids.is_empty() => {
                    let id = active_ids[rng.range(active_ids.len())];
                    if let Some(rec) = repo.by_id(id).cloned() {
                        let updated = if rng.range(2) == 0 {
                            let w = worlds[rng.range(worlds.len())];
                            let x = rng.range(4) as i32;
                            let y = rng.range(3) as i32;
                            let z = rng.range(4) as i32;
                            rec.moved_to(w, x, y, z, Rotation::IDENTITY).unwrap()
                        } else {
                            rec.picked_up().unwrap()
                        };
                        repo.put(updated);
                    }
                }
                // Combine (replace in new cell with 2-part assembly)
                2 if !active_ids.is_empty() => {
                    let id = active_ids[rng.range(active_ids.len())];
                    if let Some(rec) = repo.by_id(id).cloned() {
                        let face = Face::ALL[rng.range(6)];
                        let cands = CombinationPlanner::attachment_candidates(
                            &rec,
                            rec.x(),
                            rec.y(),
                            rec.z(),
                            face,
                            &JarAssembly::single(),
                            4,
                            320,
                            256,
                        );
                        if let Some(cand) = cands.first() {
                            let norm = cand.global().normalized().unwrap();
                            let nx = cand.global().min_x();
                            let ny = cand.global().min_y();
                            let nz = cand.global().min_z();
                            let (door, dx, dy, dz) = if let Some(d) = rec.interior_door_face() {
                                let shift_x = nx - rec.x();
                                let shift_y = ny - rec.y();
                                let shift_z = nz - rec.z();
                                (
                                    Some(d),
                                    rec.interior_door_x() - shift_x,
                                    rec.interior_door_y() - shift_y,
                                    rec.interior_door_z() - shift_z,
                                )
                            } else {
                                (None, 0, 0, 0)
                            };
                            let _ = repo.replace_in_new_cell(
                                &rec,
                                rec.world().to_owned(),
                                nx,
                                ny,
                                nz,
                                door,
                                dx,
                                dy,
                                dz,
                                &norm,
                                rec.placed(),
                            );
                        }
                    }
                }
                // Detach a part from a multi-part jar
                3 if !active_ids.is_empty() => {
                    let id = active_ids[rng.range(active_ids.len())];
                    if let Some(rec) = repo.by_id(id).cloned() {
                        let cells = rec.interior_assembly().cells();
                        let cell = cells[rng.range(cells.len())];
                        if let Ok(Some(plan)) =
                            CombinationPlanner::detach(&rec, cell.x, cell.y, cell.z)
                        {
                            let _ = repo.replace_in_new_cell(
                                &rec,
                                rec.world().to_owned(),
                                rec.x() + plan.shift_x,
                                rec.y() + plan.shift_y,
                                rec.z() + plan.shift_z,
                                plan.remaining_portal,
                                plan.remaining_portal_x,
                                plan.remaining_portal_y,
                                plan.remaining_portal_z,
                                &plan.remaining,
                                rec.placed(),
                            );
                        }
                    }
                }
                // Remove a jar
                4 if !active_ids.is_empty() => {
                    let idx = rng.range(active_ids.len());
                    let id = active_ids.swap_remove(idx);
                    repo.remove(id);
                }
                // Create carried
                _ => {
                    let id = JarId::from_u128(next_id);
                    next_id += 1;
                    let w = worlds[rng.range(worlds.len())];
                    let _ = repo.create_carried(
                        id,
                        None,
                        w,
                        0,
                        0,
                        0,
                        None,
                        0,
                        0,
                        0,
                        32,
                        &JarAssembly::single(),
                    );
                    active_ids.push(id);
                }
            }

            // Brute-force check over the whole coordinate box [-2..=6] x [-2..=5] x [-2..=6]
            for w in worlds {
                for x in -2..=6 {
                    for y in -2..=5 {
                        for z in -2..=6 {
                            let indexed = repo.placed_at(w, x, y, z);
                            let brute: Vec<JarId> = repo
                                .all()
                                .filter(|r| r.is_at(w, x, y, z))
                                .map(JarRecord::id)
                                .collect();
                            match indexed {
                                None => assert!(
                                    brute.is_empty(),
                                    "index missed placed jar(s) {brute:?} at ({w}, {x}, {y}, {z})"
                                ),
                                Some(rec) => assert!(
                                    brute.contains(&rec.id()),
                                    "index returned stale jar {} at ({w}, {x}, {y}, {z}); actual={brute:?}",
                                    rec.id()
                                ),
                            }
                        }
                    }
                }
            }

            // Also verify cell_index matches brute-force over all records.
            for c in 0..repo.next_cell() {
                let expected = repo.all().find(|r| r.cell() == c).map(JarRecord::id);
                assert_eq!(
                    repo.by_cell(c).map(JarRecord::id),
                    expected,
                    "cell_index mismatch for cell {c}"
                );
            }
        }
    }

    #[test]
    fn cell_index_stays_consistent_across_mutators_and_json_roundtrip() {
        let mut repo = JarRepository::empty();
        let j1 = JarId::from_u128(1);
        let j2 = JarId::from_u128(2);

        let r1 = repo
            .create(j1, None, "world|minecraft:overworld", 0, 64, 0, Face::North, 32, &JarAssembly::single())
            .unwrap();
        assert_eq!(r1.cell(), 0);
        assert_eq!(repo.by_cell(0).map(JarRecord::id), Some(j1));
        assert_eq!(repo.by_cell(1), None);

        let r2 = repo
            .create_carried(
                j2,
                None,
                "world|minecraft:overworld",
                0,
                64,
                0,
                None,
                0,
                0,
                0,
                32,
                &JarAssembly::single(),
            )
            .unwrap();
        assert_eq!(r2.cell(), 1);
        assert_eq!(repo.by_cell(1).map(JarRecord::id), Some(j2));

        // Replace j1 in a new cell (cell 2): cell 0 must be cleared, cell 2 mapped to j1.
        let r1_new = repo
            .replace_in_new_cell(
                &r1,
                "world|minecraft:overworld",
                5,
                64,
                5,
                Some(Face::South),
                0,
                0,
                0,
                &JarAssembly::single(),
                true,
            )
            .unwrap();
        assert_eq!(r1_new.cell(), 2);
        assert_eq!(repo.by_cell(0), None);
        assert_eq!(repo.by_cell(2).map(JarRecord::id), Some(j1));

        // JSON round-trip preserves cell_index.
        let decoded = JarRepository::from_json(&repo.to_json()).unwrap().repo;
        assert_eq!(decoded.by_cell(0), None);
        assert_eq!(decoded.by_cell(1).map(JarRecord::id), Some(j2));
        assert_eq!(decoded.by_cell(2).map(JarRecord::id), Some(j1));

        // Remove clears cell_index.
        repo.remove(j2);
        assert_eq!(repo.by_cell(1), None);
    }

    #[test]
    fn layout_persists_in_json_and_defaults_to_none_when_absent() {
        let mut repo = JarRepository::empty();
        assert_eq!(repo.layout(), None);
        let without_layout = repo.to_json();
        assert!(!without_layout.contains("\"layout\""));
        let decoded_absent = JarRepository::from_json(&without_layout).unwrap().repo;
        assert_eq!(decoded_absent.layout(), None);

        let layout = LayoutConfig {
            stride: 320,
            gap: 24,
            base_y: 64,
        };
        repo.set_layout(layout);
        assert!(repo.take_dirty());
        // Setting identical layout is a no-op.
        repo.set_layout(layout);
        assert!(!repo.is_dirty());

        let json = repo.to_json();
        assert!(json.contains("\"layout\""));
        let decoded = JarRepository::from_json(&json).unwrap().repo;
        assert_eq!(decoded.layout(), Some(layout));

        // Invalid layout fails parse.
        let bad = r#"{"version":1,"next_cell":0,"layout":{"stride":"nope","gap":24,"base_y":64},"jars":[]}"#;
        assert!(JarRepository::from_json(bad).is_err());
    }

    // Plan 05: any-world lookups used by events that carry no world (piston, non-player break).
    #[test]
    fn any_world_lookups_and_placed_ids() {
        let mut repo = JarRepository::empty();
        assert!(!repo.has_placed_jars());
        assert!(repo.placed_at_any_world(0, 0, 0).is_empty());
        assert!(repo.placed_jar_ids().is_empty());

        let a = JarId::from_u128(1);
        let b = JarId::from_u128(2);
        let two = JarAssembly::rectangle(2, 1).unwrap();
        repo.create(a, None, "world|minecraft:overworld", 10, 64, 10, Face::North, 32, &two).unwrap();
        repo.create(b, None, "nether", 10, 64, 10, Face::South, 32, &JarAssembly::single()).unwrap();
        assert!(repo.has_placed_jars());

        // Same coordinates in two worlds -> both records are returned.
        let hits: Vec<JarId> = repo.placed_at_any_world(10, 64, 10).iter().map(|r| r.id()).collect();
        assert_eq!(hits.len(), 2);
        assert!(hits.contains(&a) && hits.contains(&b));
        // Second cell of the 2x1 jar exists only in "world|minecraft:overworld".
        let hits = repo.placed_at_any_world(11, 64, 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id(), a);
        assert!(repo.placed_at_any_world(12, 64, 10).is_empty());
        assert!(repo.placed_at_any_world(10, 64, 11).is_empty());
        assert_eq!(repo.placed_jar_ids().len(), 2);

        // Picked-up jars leave the footprint and the placed list.
        let picked = repo.by_id(a).unwrap().picked_up().unwrap();
        repo.put(picked);
        assert!(repo.placed_at_any_world(11, 64, 10).is_empty());
        assert_eq!(repo.placed_jar_ids(), vec![b]);
    }

    #[test]
    fn placed_near_any_world_radius_and_per_world_cap() {
        let mut repo = JarRepository::empty();
        let near = JarId::from_u128(1);
        let far = JarId::from_u128(2);
        repo.create(near, None, "world|minecraft:overworld", 100, 64, 100, Face::North, 32, &JarAssembly::single()).unwrap();
        repo.create(far, None, "world|minecraft:overworld", 400, 64, 400, Face::North, 32, &JarAssembly::single()).unwrap();
        assert_eq!(repo.placed_near_any_world([110, 70, 105], 16, 64), vec![near]);
        assert!(repo.placed_near_any_world([110, 70, 105], 16, 1).is_empty(), "world over the cap is skipped");
        assert!(repo.placed_near_any_world([110, 70, 105], -1, 64).is_empty());
        assert!(repo.placed_near_any_world([200, 70, 200], 16, 64).is_empty());
    }

    #[test]
    fn doomed_list_persists_and_is_cleared_with_the_jar() {
        let mut repo = JarRepository::empty();
        let a = jid(1);
        let b = jid(2);
        repo.create(a, None, "world|minecraft:overworld", 0, 64, 0, Face::North, 32, &JarAssembly::single()).unwrap();
        repo.create_carried(b, None, "world|minecraft:overworld", 0, 64, 0, None, 0, 0, 0, 32, &JarAssembly::single())
            .unwrap();
        let _ = repo.take_dirty();
        assert!(!repo.doom_add(jid(99), 100), "unknown jar cannot be doomed");
        assert!(repo.doom_add(b, 500));
        assert!(repo.is_dirty());
        assert!(!repo.doom_add(b, 900), "already listed");
        let json = repo.to_json();
        assert!(json.contains("\"doomed\""));
        let loaded = JarRepository::from_json(&json).unwrap();
        assert!(loaded.skipped.is_empty());
        assert_eq!(loaded.repo.doomed().remaining(b), Some(500));
        assert!(!loaded.repo.is_dirty());
        assert_eq!(loaded.repo.to_json(), json);

        let mut repo = loaded.repo;
        assert!(repo.doom_advance(499).is_empty());
        assert_eq!(repo.doomed().remaining(b), Some(1));
        assert_eq!(repo.doom_advance(1), vec![b]);
        assert!(repo.doomed().is_empty());
        // No "doomed" key when empty.
        assert!(!repo.to_json().contains("doomed"));

        assert!(repo.doom_add(b, 10));
        assert!(repo.doom_remove(b));
        assert!(!repo.doom_remove(b));
        assert!(repo.doom_add(b, 10));
        repo.remove(b);
        assert!(repo.doomed().is_empty(), "removing a jar drops it from the list");
    }

    #[test]
    fn replace_in_new_cell_keeps_id_and_moves_cell_index() {
        let mut repo = JarRepository::empty();
        let a = jid(7);
        let old = repo
            .create(a, Some(pid(1)), "world|minecraft:overworld", 10, 64, 10, Face::North, 32, &JarAssembly::single())
            .unwrap();
        repo.rename(a, Some("Keep"));
        let wide = JarAssembly::cuboid(2, 1, 1).unwrap();
        let new = repo
            .replace_in_new_cell(&old, "world|minecraft:overworld", 9, 64, 10, Some(Face::North), 1, 0, 0, &wide, true)
            .unwrap();
        assert_eq!(new.id(), a);
        assert_ne!(new.cell(), old.cell());
        assert_eq!(new.name(), Some("Keep"));
        assert!(repo.by_cell(old.cell()).is_none(), "old cell is abandoned");
        assert_eq!(repo.by_cell(new.cell()).map(JarRecord::id), Some(a));
        assert_eq!(repo.next_cell(), new.cell() + 1);
        // Restoring the old record (rollback) swaps the cell index back.
        repo.put(old.clone());
        assert_eq!(repo.by_cell(old.cell()).map(JarRecord::id), Some(a));
        assert!(repo.by_cell(new.cell()).is_none());
        assert_eq!(repo.placed_at("world|minecraft:overworld", 10, 64, 10).map(JarRecord::id), Some(a));
        assert!(repo.placed_at("world|minecraft:overworld", 9, 64, 10).is_none());
    }

    // ---- Plan 07: portal spatial index and sightings -------------------------------------

    fn make_placed(repo: &mut JarRepository, id: u128, world: &str, x: i32, z: i32, asm: &JarAssembly) -> JarRecord {
        repo.create(jid(id), None, world, x, 64, z, Face::North, 16, asm)
            .expect("create")
    }

    #[test]
    fn portal_index_tracks_create_move_pickup_portal_toggle_remove() {
        let mut repo = JarRepository::empty();
        assert!(!repo.has_placed_portals());
        let single = JarAssembly::single();
        let rec = make_placed(&mut repo, 1, "world|minecraft:overworld", 10, 20, &single);
        assert!(repo.has_placed_portals());
        assert!(repo.portal_index_is_consistent());
        // box x [8.5,13.5]... -> chunk 0; z [18.5,..] -> chunk 1 (z 16..31)
        let ids = repo.portal_jars_in_chunk("world|minecraft:overworld", 0, 1);
        assert_eq!(ids, vec![jid(1)]);
        assert!(repo.portal_jars_in_chunk("world|minecraft:overworld", 5, 5).is_empty());
        assert!(repo.portal_jars_in_chunk("other", 0, 1).is_empty());

        // picked up: leaves the index
        let carried = rec.picked_up().expect("picked up");
        repo.put(carried.clone());
        assert!(!repo.has_placed_portals());
        assert!(repo.portal_index_is_consistent());

        // placed again elsewhere (different chunk)
        let moved = carried.moved_to("world|minecraft:overworld", 200, 64, -40, Rotation::IDENTITY).expect("moved");
        repo.put(moved.clone());
        assert!(repo.portal_index_is_consistent());
        assert!(repo.portal_jars_in_chunk("world|minecraft:overworld", 0, 1).is_empty());
        assert!(!repo.portal_jars_in_chunk("world|minecraft:overworld", 12, -3).is_empty());

        // portal removed -> out of the index
        let no_portal = moved.without_portal().expect("without portal");
        repo.put(no_portal.clone());
        assert!(!repo.has_placed_portals());
        assert!(repo.portal_index_is_consistent());

        // portal installed again, then deleted
        let with = no_portal.with_portal(0, 0, 0, Some(Face::East)).expect("with portal");
        repo.put(with);
        assert!(repo.has_placed_portals());
        assert!(repo.portal_index_is_consistent());
        repo.remove(jid(1));
        assert!(!repo.has_placed_portals());
        assert!(repo.portal_index_is_consistent());
    }

    #[test]
    fn portal_index_spans_chunks_and_worlds() {
        let mut repo = JarRepository::empty();
        // A 6-wide jar near a chunk border overlaps several chunks on X and Z.
        let wide = JarAssembly::cuboid(6, 1, 6).expect("cuboid");
        make_placed(&mut repo, 1, "world|minecraft:overworld", 14, 14, &wide);
        make_placed(&mut repo, 2, "nether", 14, 14, &JarAssembly::single());
        assert!(repo.portal_index_is_consistent());
        // x [14-1.5-.., 14+6+1.5] = [9.5+..]: covers chunks -? .. 1 on both axes
        let a = repo.portal_jars_in_chunk("world|minecraft:overworld", 0, 0);
        let b = repo.portal_jars_in_chunk("world|minecraft:overworld", 1, 1);
        assert_eq!(a, vec![jid(1)]);
        assert_eq!(b, vec![jid(1)]);
        assert_eq!(repo.portal_jars_in_chunk("nether", 0, 0), vec![jid(2)]);
        repo.remove(jid(1));
        assert!(repo.portal_jars_in_chunk("world|minecraft:overworld", 0, 0).is_empty());
        assert!(repo.portal_index_is_consistent());
        assert!(repo.has_placed_portals());
    }

    #[test]
    fn portal_index_two_jars_share_a_chunk() {
        let mut repo = JarRepository::empty();
        make_placed(&mut repo, 1, "world|minecraft:overworld", 2, 2, &JarAssembly::single());
        make_placed(&mut repo, 2, "world|minecraft:overworld", 6, 6, &JarAssembly::single());
        let mut ids = repo.portal_jars_in_chunk("world|minecraft:overworld", 0, 0);
        ids.sort();
        assert_eq!(ids, vec![jid(1), jid(2)]);
        repo.remove(jid(1));
        assert_eq!(repo.portal_jars_in_chunk("world|minecraft:overworld", 0, 0), vec![jid(2)]);
        assert!(repo.portal_index_is_consistent());
    }

    #[test]
    fn portal_index_is_rebuilt_on_load() {
        let mut repo = JarRepository::empty();
        make_placed(&mut repo, 1, "world|minecraft:overworld", 10, 20, &JarAssembly::single());
        let loaded = JarRepository::from_json(&repo.to_json()).expect("load").repo;
        assert!(loaded.portal_index_is_consistent());
        assert_eq!(loaded.portal_jars_in_chunk("world|minecraft:overworld", 0, 1), vec![jid(1)]);
    }

    #[test]
    fn sightings_roundtrip_in_jars_json_and_follow_record_lifetime() {
        let mut repo = JarRepository::empty();
        make_placed(&mut repo, 1, "world|minecraft:overworld", 10, 20, &JarAssembly::single());
        let _ = repo.take_dirty();
        // unknown jar ignored
        assert!(!repo.record_sighting(jid(99), Holder::Unknown, 5));
        assert!(repo.record_sighting(jid(1), Holder::Player(pid(7)), 5));
        assert!(repo.is_dirty());
        let _ = repo.take_dirty();
        // tick-only refresh does not dirty the repository
        assert!(!repo.record_sighting(jid(1), Holder::Player(pid(7)), 9));
        assert!(!repo.is_dirty());
        assert!(repo.sighting(jid(1)).is_some());
        let json = repo.to_json();
        assert!(json.contains("\"sightings\""));
        let loaded = JarRepository::from_json(&json).expect("load").repo;
        assert_eq!(loaded.sighting(jid(1)).map(|s| s.holder.clone()), Some(Holder::Player(pid(7))));
        // placing forgets, removing forgets
        let mut repo = loaded;
        assert!(repo.forget_sighting(jid(1)));
        assert!(!repo.forget_sighting(jid(1)));
        repo.record_sighting(jid(1), Holder::Unknown, 1);
        repo.remove(jid(1));
        assert!(repo.sighting(jid(1)).is_none());
        assert!(!repo.to_json().contains("sightings"));
    }

    #[test]
    fn invalid_sightings_do_not_poison_the_load() {
        let mut repo = JarRepository::empty();
        make_placed(&mut repo, 1, "world|minecraft:overworld", 10, 20, &JarAssembly::single());
        let mut v: Value = serde_json::from_str(&repo.to_json()).expect("json");
        v["sightings"] = serde_json::json!([{"jar": "x"}]);
        let outcome = JarRepository::from_json(&v.to_string()).expect("load");
        assert_eq!(outcome.skipped.len(), 1);
        assert_eq!(outcome.repo.len(), 1);
    }

    // ---- Plan 09 A5: exterior viewer index ------------------------------------------------

    #[test]
    fn viewer_index_tracks_place_pickup_move_radius_and_remove() {
        let mut repo = JarRepository::empty();
        let single = JarAssembly::single();
        // Not placed yet (carried): never indexed.
        assert!(repo.viewer_index_is_consistent());
        let rec = make_placed(&mut repo, 1, "world|minecraft:overworld", 10, 20, &single);
        assert!(repo.viewer_index_is_consistent());
        // centre (10.5, 20.5), radius 6 -> x/z in [4.5, 16.5] -> chunks x 0..=1, z 0..=1.
        for (cx, cz) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
            assert_eq!(repo.viewer_jars_in_chunk("world|minecraft:overworld", cx, cz), &[jid(1)], "chunk {cx} {cz}");
        }
        assert!(repo.viewer_jars_in_chunk("world|minecraft:overworld", 2, 1).is_empty());
        assert!(repo.viewer_jars_in_chunk("other", 0, 0).is_empty());

        // a player anywhere inside the exact box stands in an indexed chunk
        let c = rec.outside_center();
        for dx in [-6.0, 0.0, 6.0] {
            for dz in [-6.0, 0.0, 6.0] {
                let (px, pz) = (c[0] + dx, c[2] + dz);
                let (cx, cz) = ((px / 16.0).floor() as i32, (pz / 16.0).floor() as i32);
                assert!(repo.viewer_jars_in_chunk("world|minecraft:overworld", cx, cz).contains(&jid(1)));
            }
        }

        // radius change rebuilds
        repo.set_viewer_radius(40.0);
        assert!(repo.viewer_index_is_consistent());
        assert!(!repo.viewer_jars_in_chunk("world|minecraft:overworld", -2, 0).is_empty());
        repo.set_viewer_radius(6.0);
        assert!(repo.viewer_index_is_consistent());
        assert!(repo.viewer_jars_in_chunk("world|minecraft:overworld", -2, 0).is_empty());
        repo.set_viewer_radius(f64::NAN);
        assert!(repo.viewer_index_is_consistent());

        // picked up: leaves the index; placed elsewhere: moves
        let carried = rec.picked_up().expect("picked up");
        repo.put(carried.clone());
        assert!(repo.viewer_jars_in_chunk("world|minecraft:overworld", 0, 0).is_empty());
        assert!(repo.viewer_index_is_consistent());
        let moved = carried.moved_to("world|minecraft:overworld", 200, 64, -40, Rotation::IDENTITY).expect("moved");
        repo.put(moved);
        assert!(repo.viewer_index_is_consistent());
        assert!(!repo.viewer_jars_in_chunk("world|minecraft:overworld", 12, -3).is_empty());

        // a jar without a portal is indexed too; removal clears it
        let second = repo.create(jid(2), None, "world|minecraft:overworld", 300, 64, 300, Face::North, 16, &single).expect("second");
        repo.put(second.without_portal().expect("no portal"));
        assert!(repo.viewer_index_is_consistent());
        assert!(!repo.viewer_jars_in_chunk("world|minecraft:overworld", 18, 18).is_empty());
        let _ = repo.remove(jid(2));
        let _ = repo.remove(jid(1));
        assert!(repo.viewer_index_is_consistent());
        assert!(repo.viewer_jars_in_chunk("world|minecraft:overworld", 18, 18).is_empty());
    }


    // Plan 13 B: a jars.json written before world keys existed stores the bare shared name; it
    // means the overworld, is migrated in memory and rewritten in the key form by the next save.
    #[test]
    fn legacy_bare_world_names_load_as_the_overworld_and_migrate_on_save() {
        let legacy = r#"{
            "version": 1,
            "next_cell": 3,
            "jars": [
                {"id": "5b0c2d0e-6a51-4f0b-9c3e-2f6a1d7e8b90", "world": "world", "x": 5, "y": 64, "z": 6,
                 "cell": 1, "scale": 32, "parts": [[0, 0, 0, 1, 1, 1]], "placed": true},
                {"id": "9a1e7c44-3d2b-4c7e-8f10-b6d5a4c3e2f1", "world": "world|minecraft:the_nether", "x": 5, "y": 64, "z": 6,
                 "cell": 2, "scale": 32, "parts": [[0, 0, 0, 1, 1, 1]], "placed": true}
            ]
        }"#;
        let loaded = JarRepository::from_json(legacy).unwrap();
        assert!(loaded.skipped.is_empty());
        // the legacy jar is in the overworld, the keyed one in the nether, at the same coordinates
        let ow = loaded.repo.placed_at("world|minecraft:overworld", 5, 64, 6).unwrap();
        assert_eq!(ow.world(), "world|minecraft:overworld");
        let ne = loaded.repo.placed_at("world|minecraft:the_nether", 5, 64, 6).unwrap();
        assert_ne!(ow.id(), ne.id());
        assert!(loaded.repo.placed_at("world", 5, 64, 6).is_none());
        // the next save writes the key form and loads back to the same repository
        let saved = loaded.repo.to_json();
        assert!(saved.contains("\"world|minecraft:overworld\""));
        assert!(!saved.contains("\"world\": \"world\"") && !saved.contains("\"world\":\"world\""));
        let again = JarRepository::from_json(&saved).unwrap();
        assert_eq!(again.repo.to_json(), saved);
    }

    // Plan 13 B: a file that does not parse is an error and nothing of it is interpreted.
    #[test]
    fn unparseable_legacy_file_is_an_error_not_a_partial_migration() {
        assert!(JarRepository::from_json(r#"{"version": 1, "jars": [{"world": "world""#).is_err());
        assert!(JarRepository::from_json("world").is_err());
    }
}
