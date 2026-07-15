//! SceneContext V2 types — structured shared state for cafe-4.
//!
//! These types replace the flat fields in [`super::SceneContext`] with
//! namespaced entities (`persons`, `beds`, `zones`) that support
//! multiple instances per type. The flat accessors on `SceneContext` are
//! retained as backward-compatibility wrappers for the cafe-3 FSMs.

use crate::roi::RoiDef;
use serde::Serialize;

pub use mana_fsm::temporal::{PhaseOfDay, TemporalContext, TimeOfDay};

use super::{BBox, Keypoint, Location, Posture};

// ── Person ─────────────────────────────────────────────────────

/// Role assigned to a tracked person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum PersonRole {
    Resident,
    Staff,
    Visitor,
    #[default]
    Unknown,
}

/// Sleep state (requires face_sleep model — future).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum SleepState {
    Sleeping,
    Awake,
    #[default]
    Unknown,
}

/// Per-person flags for quick state queries.
#[derive(Debug, Clone, Default, Serialize)]
pub struct PersonFlags {
    pub in_bed: bool,
    pub in_unsafe_zone: bool,
    pub motion_rapid: bool,
    pub unattended_long: bool,
}

/// A person tracked by the system.
///
/// In cafe-3 there is always exactly one person (index 0, role Resident).
/// cafe-4 supports N persons; `person_count` is `persons.len()`.
#[derive(Debug, Clone)]
pub struct PersonState {
    pub id: u32,
    pub role: PersonRole,
    pub bbox: Option<BBox>,
    pub posture: Posture,
    pub posture_conf: f32,
    pub location: Location,
    pub location_conf: f32,
    pub keypoints: Vec<Keypoint>,
    pub sleep_state: SleepState,
    pub flags: PersonFlags,
}

impl Default for PersonState {
    fn default() -> Self {
        Self {
            id: 0,
            role: PersonRole::Resident,
            bbox: None,
            posture: Posture::OutOfView,
            posture_conf: 0.0,
            location: Location::Unknown,
            location_conf: 0.0,
            keypoints: vec![],
            sleep_state: SleepState::Unknown,
            flags: PersonFlags::default(),
        }
    }
}

impl PersonState {
    #[must_use]
    pub fn with_bbox(id: u32, bbox: BBox, role: PersonRole) -> Self {
        Self {
            id,
            role,
            bbox: Some(bbox),
            ..Default::default()
        }
    }
}

// ── Bed ────────────────────────────────────────────────────────

/// Published rail state snapshot (read from BedRails FSM, exposed via SceneContext).
///
/// This is the *output* of the BedRails FSM, not its internal debounce state.
/// Other FSMs and [`CompositeCondition`]s read this to compose cross-scope timers.
/// Per-rail position state for cafe-4 structured status snapshot.
/// Fields populated by BedRails, read by status sync in future releases.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub(crate) struct RailStateContext {
    pub(crate) id: String,
    pub(crate) position: crate::rails::RailPosition,
    pub(crate) position_conf: f32,
    pub(crate) deviation: bool,
}

/// Bed context — state of a single bed exposed through SceneContext.
///
/// The detailed state machine (BedState HSM, BedRails HSM) manages the
/// internal logic. `BedContext` is the *published* snapshot that other
/// components read.  The `roi` and `rails` fields are stored for
/// cafe-4 structured status but not yet consumed by current FSMs.
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub(crate) struct BedContext {
    pub(crate) id: String,
    pub(crate) roi: Option<RoiDef>,
    /// Whether the bed currently has a resident (derived from BedState HSM).
    pub(crate) occupied: bool,
    /// Whether the resident is at the bed edge (sitting on edge, partial overlap).
    pub(crate) edge: bool,
    /// Current bed substate leaf name — published by BedState HSM each tick.
    /// Used by timer conditions (is_sleeping, is_restless) and status queries.
    pub(crate) leaf: &'static str,
    /// Index into [`SceneContext::persons`] of the occupying person, if any.
    pub(crate) occupied_by: Option<usize>,
    /// Current rail positions (published by BedRails FSM).
    pub(crate) rails: Vec<RailStateContext>,
}

impl BedContext {
    pub(crate) fn new(id: String, roi: Option<RoiDef>) -> Self {
        Self {
            id,
            roi,
            occupied: false,
            edge: false,
            leaf: "empty",
            occupied_by: None,
            rails: vec![],
        }
    }
}

// ── Zones ──────────────────────────────────────────────────────

/// Semantic zone kind — maps a ROI to a clinical/security meaning.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum ZoneKind {
    Bed,
    Entry,
    Bathroom,
    Chair,
    Walkway,
    /// Rail sub-zone (tied to a bed via [`Zone::bed_id`]).
    Rail,
    /// Virtual line with A/B sides for line-crossing detection.
    VirtualLine {
        a: String,
        b: String,
    },
    Custom,
}

/// A named spatial zone.
#[derive(Debug, Clone)]
pub struct Zone {
    pub id: String,
    pub kind: ZoneKind,
    pub roi: RoiDef,
    /// For [`ZoneKind::Rail`] zones, the bed this rail belongs to.
    pub bed_id: Option<String>,
}

/// Collection of configured zones with spatial queries.
#[derive(Debug, Clone, Default)]
pub struct ZoneRegistry {
    zones: Vec<Zone>,
}

impl ZoneRegistry {
    #[must_use]
    pub fn new() -> Self {
        Self { zones: vec![] }
    }

    pub fn add(&mut self, zone: Zone) {
        self.zones.push(zone);
    }

    #[must_use]
    pub fn get(&self, id: &str) -> Option<&Zone> {
        self.zones.iter().find(|z| z.id == id)
    }

    /// Find all zones whose ROI overlaps with a bounding box.
    #[must_use]
    pub fn overlapping(&self, bbox: &BBox) -> Vec<&Zone> {
        self.zones
            .iter()
            .filter(|z| super::aabb_overlap(bbox, &zone_to_bbox(&z.roi)))
            .collect()
    }

    /// Find the zone with the highest overlap ratio for a bbox.
    #[must_use]
    pub fn best_match(&self, bbox: &BBox) -> Option<&Zone> {
        self.zones
            .iter()
            .filter(|z| {
                super::aabb_overlap(bbox, &zone_to_bbox(&z.roi))
                    && super::intersection_area(bbox, &zone_to_bbox(&z.roi)).is_finite()
            })
            .max_by(|a, b| {
                let ia = super::intersection_area(bbox, &zone_to_bbox(&a.roi));
                let ib = super::intersection_area(bbox, &zone_to_bbox(&b.roi));
                ia.partial_cmp(&ib).unwrap_or(std::cmp::Ordering::Equal)
            })
    }

    pub fn iter(&self) -> impl Iterator<Item = &Zone> {
        self.zones.iter()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.zones.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.zones.is_empty()
    }
}

fn zone_to_bbox(roi: &RoiDef) -> BBox {
    roi.as_bbox()
}
