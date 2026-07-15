//! Bed occupancy domain — 3-level hierarchical state enum.
//!
//! # Hierarchy
//!
//! ```text
//! BedOccupancy
//! ├── Empty                                    [leaf]
//! └── Occupied                                 [superstate]
//!     ├── Lying                                [superstate]
//!     │   ├── Sleeping(SleepingData)           [leaf + local data]
//!     │   ├── Restless(RestlessData)           [leaf + local data]
//!     │   └── TryingToSitUp(SitUpData)         [leaf + local data]
//!     ├── Sitting                              [superstate]
//!     │   ├── SittingBack                      [leaf]
//!     │   └── SittingEdge                      [leaf]
//!     └── StandingEdge                         [leaf]
//! ```
//!
//! State-local data is embedded in the enum variant — when the state
//! changes, the old data is consumed by `on_exit` and the new data is
//! initialised by `on_enter`. This guarantees that `stillness_ticks`
//! cannot be read when the bed is `Empty`.

use crate::hsm::StateId;
use crate::timers::TimerId;
use crate::{Location, Posture};

// ── Alert codes ─────────────────────────────────────────────────

pub(crate) const BED_EXIT: &str = "BED_EXIT";
pub(crate) const GETTING_UP_ATTEMPT: &str = "GETTING_UP_ATTEMPT";

// ── HSM leaf constants (string form kept for logging / StatusSnapshot) ──

pub(crate) const ID_EMPTY: &str = "empty";
pub(crate) const ID_OCCUPIED: &str = "occupied";
pub(crate) const ID_LYING: &str = "lying";
pub(crate) const ID_SLEEPING: &str = "sleeping";
pub(crate) const ID_RESTLESS: &str = "restless";
pub(crate) const ID_TRYING_TO_SIT_UP: &str = "trying_to_sit_up";
pub(crate) const ID_SITTING: &str = "sitting";
pub(crate) const ID_SITTING_BACK: &str = "sitting_back";
pub(crate) const ID_SITTING_EDGE: &str = "sitting_edge";
pub(crate) const ID_STANDING_EDGE: &str = "standing_edge";

// ── Clinical phase from bed leaf (single source of truth) ──────────────

/// Coarse clinical phase of the bed, derived from the FSM's current leaf.
///
/// This is the bridge that lets consumers (`/ClinicalState`) derive clinical
/// meaning from the **FSM state** — which has hysteresis and confirmation
/// applied — instead of re-inferring it from instantaneous posture (which would
/// diverge from the FSM during transitions). One source of truth: the leaf.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BedPhase {
    /// Not in bed (leaf `empty`) — resident present in room but off the bed.
    OffBed,
    /// Lying in bed (`sleeping` / `restless`) — active monitoring.
    Lying,
    /// Getting up / at the edge (`trying_to_sit_up` / `sitting_*` /
    /// `standing_edge`) — the bed-exit risk window.
    Exiting,
}

/// Map a bed-leaf display string (as written to `SceneContext::bed_leaf`) to its
/// clinical phase. Exhaustive over the leaf `ID_*` constants — a new leaf added
/// to `BedLeaf::display` without a case here falls back to `OffBed` (fail-safe).
#[must_use]
pub fn bed_phase(leaf: &str) -> BedPhase {
    match leaf {
        ID_SLEEPING | ID_RESTLESS => BedPhase::Lying,
        ID_TRYING_TO_SIT_UP | ID_SITTING | ID_SITTING_BACK | ID_SITTING_EDGE | ID_STANDING_EDGE => {
            BedPhase::Exiting
        }
        _ => BedPhase::OffBed,
    }
}

// ── BedLeaf — type-safe leaf identity (compile-time transition table) ──

/// Leaf-level bed state identity.  Used by the transition engine instead
/// of string keys — renaming a variant breaks at compile time, not runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BedLeaf {
    Empty,
    Sleeping,
    Restless,
    TryingToSitUp,
    SittingBack,
    SittingEdge,
    StandingEdge,
}

impl BedLeaf {
    pub(crate) fn display(self) -> &'static str {
        match self {
            Self::Empty => ID_EMPTY,
            Self::Sleeping => ID_SLEEPING,
            Self::Restless => ID_RESTLESS,
            Self::TryingToSitUp => ID_TRYING_TO_SIT_UP,
            Self::SittingBack => ID_SITTING_BACK,
            Self::SittingEdge => ID_SITTING_EDGE,
            Self::StandingEdge => ID_STANDING_EDGE,
        }
    }
}

// ── HSM events ──────────────────────────────────────────────────

#[derive(Debug, Clone)]
pub(crate) enum BedEvent {
    Observation {
        posture: Posture,
        location: Location,
    },
    /// Constructed only in tests (bed/tests/posture.rs).  The transition
    /// engine matches against these variants but the compiler cannot see
    /// cross-crate construction from #[cfg(test)] modules.
    #[allow(dead_code)]
    TimerElapsed { timer_id: TimerId },
    #[allow(dead_code)]
    Vacated,
}

// ── State-local data types ──────────────────────────────────────

/// Data that only exists while Sleeping is active.
#[derive(Debug, Clone)]
pub(crate) struct SleepingData {
    pub(crate) entered_at_tick: u64,
    pub(crate) total_stillness_ticks: u64,
}

impl SleepingData {
    pub(crate) fn tick(&mut self) {
        self.total_stillness_ticks = self.total_stillness_ticks.saturating_add(1);
    }
}

/// Data that only exists while Restless is active.
#[derive(Debug, Clone)]
pub(crate) struct RestlessData {
    pub(crate) entered_at_tick: u64,
    pub(crate) peak_displacement: f32,
    pub(crate) prev_center: Option<(f32, f32)>,
}

impl RestlessData {
    pub(crate) fn tick(&mut self, bbox: &crate::BBox) {
        let cx = bbox.x as f32 + bbox.w as f32 * 0.5;
        let cy = bbox.y as f32 + bbox.h as f32 * 0.5;
        if let Some((px, py)) = self.prev_center {
            let dx = cx - px;
            let dy = cy - py;
            let displacement = (dx * dx + dy * dy).sqrt();
            if displacement > self.peak_displacement {
                self.peak_displacement = displacement;
            }
        }
        self.prev_center = Some((cx, cy));
    }
}

/// Data that only exists while TryingToSitUp is active.
#[derive(Debug, Clone)]
pub(crate) struct SitUpData {
    pub(crate) head_elevation_started_at_tick: u64,
}

// ── Hierarchical occupancy enumeration ──────────────────────────

#[derive(Debug, Clone)]
pub(crate) enum BedOccupancy {
    Empty,
    Occupied(OccupiedState),
}

#[derive(Debug, Clone)]
pub(crate) enum OccupiedState {
    Lying(LyingState),
    Sitting(SittingState),
    StandingEdge,
}

#[derive(Debug, Clone)]
pub(crate) enum LyingState {
    Sleeping(SleepingData),
    Restless(RestlessData),
    TryingToSitUp(SitUpData),
}

#[derive(Debug, Clone)]
pub(crate) enum SittingState {
    SittingBack,
    SittingEdge,
}

// ── BedOccupancy structural equality ──────────────────────────

/// Compares only the structural variant, not state-local data.
/// Two `Sleeping` variants with different `total_stillness_ticks`
/// are structurally equal — the metric is clinical data, not
/// HSM identity. Uses the same `display()` mapping that powers the
/// transition engine so variant and path stay in sync.
impl PartialEq for BedOccupancy {
    fn eq(&self, other: &Self) -> bool {
        self.display() == other.display()
    }
}

// ── BedOccupancy navigation ─────────────────────────────────────

impl BedOccupancy {
    pub(crate) fn occupied(&self) -> bool {
        matches!(self, Self::Occupied(_))
    }

    /// Leaf state name for status display and transition matching.
    pub(crate) fn display(&self) -> &'static str {
        self.leaf().display()
    }

    /// Type-safe leaf identity for the transition engine.
    pub(crate) fn leaf(&self) -> BedLeaf {
        match self {
            Self::Empty => BedLeaf::Empty,
            Self::Occupied(OccupiedState::Lying(LyingState::Sleeping(_))) => BedLeaf::Sleeping,
            Self::Occupied(OccupiedState::Lying(LyingState::Restless(_))) => BedLeaf::Restless,
            Self::Occupied(OccupiedState::Lying(LyingState::TryingToSitUp(_))) => {
                BedLeaf::TryingToSitUp
            }
            Self::Occupied(OccupiedState::Sitting(SittingState::SittingBack)) => {
                BedLeaf::SittingBack
            }
            Self::Occupied(OccupiedState::Sitting(SittingState::SittingEdge)) => {
                BedLeaf::SittingEdge
            }
            Self::Occupied(OccupiedState::StandingEdge) => BedLeaf::StandingEdge,
        }
    }

    /// Construct a `BedOccupancy` from a leaf with default state-local data.
    pub(crate) fn from_leaf(leaf: BedLeaf, tick: u64) -> Self {
        match leaf {
            BedLeaf::Empty => Self::Empty,
            BedLeaf::Sleeping => Self::new_sleeping(tick),
            BedLeaf::Restless => Self::new_restless(tick),
            BedLeaf::TryingToSitUp => Self::new_trying_to_sit_up(tick),
            BedLeaf::SittingBack => Self::new_sitting_back(),
            BedLeaf::SittingEdge => Self::new_sitting_edge(),
            BedLeaf::StandingEdge => Self::new_standing_edge(),
        }
    }

    /// Whether this is under the `Lying` superstate.
    pub(crate) fn is_lying_substate(&self) -> bool {
        matches!(self, Self::Occupied(OccupiedState::Lying(_)))
    }

    /// Whether the resident is at the bed edge.
    pub(crate) fn is_edge(&self) -> bool {
        matches!(
            self,
            Self::Occupied(
                OccupiedState::Sitting(SittingState::SittingEdge) | OccupiedState::StandingEdge
            )
        )
    }

    // ── Leaf predicates (used by tests and external readers) ──
    // The compiler cannot see usage from #[cfg(test)] compilation units.

    #[allow(dead_code)]
    pub(crate) fn is_sleeping(&self) -> bool {
        matches!(
            self,
            Self::Occupied(OccupiedState::Lying(LyingState::Sleeping(_)))
        )
    }

    #[allow(dead_code)]
    pub(crate) fn is_restless(&self) -> bool {
        matches!(
            self,
            Self::Occupied(OccupiedState::Lying(LyingState::Restless(_)))
        )
    }

    #[allow(dead_code)]
    pub(crate) fn is_trying_to_sit_up(&self) -> bool {
        matches!(
            self,
            Self::Occupied(OccupiedState::Lying(LyingState::TryingToSitUp(_)))
        )
    }

    #[allow(dead_code)]
    pub(crate) fn is_sitting_back(&self) -> bool {
        matches!(
            self,
            Self::Occupied(OccupiedState::Sitting(SittingState::SittingBack))
        )
    }

    pub(crate) fn is_sitting_edge(&self) -> bool {
        matches!(
            self,
            Self::Occupied(OccupiedState::Sitting(SittingState::SittingEdge))
        )
    }

    pub(crate) fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }

    // ── State-local data accessors ──

    #[allow(dead_code)]
    pub(crate) fn sleeping_data(&self) -> Option<&SleepingData> {
        if let Self::Occupied(OccupiedState::Lying(LyingState::Sleeping(d))) = self {
            Some(d)
        } else {
            None
        }
    }

    pub(crate) fn sleeping_data_mut(&mut self) -> Option<&mut SleepingData> {
        if let Self::Occupied(OccupiedState::Lying(LyingState::Sleeping(d))) = self {
            Some(d)
        } else {
            None
        }
    }

    #[allow(dead_code)]
    pub(crate) fn restless_data(&self) -> Option<&RestlessData> {
        if let Self::Occupied(OccupiedState::Lying(LyingState::Restless(d))) = self {
            Some(d)
        } else {
            None
        }
    }

    pub(crate) fn restless_data_mut(&mut self) -> Option<&mut RestlessData> {
        if let Self::Occupied(OccupiedState::Lying(LyingState::Restless(d))) = self {
            Some(d)
        } else {
            None
        }
    }

    // ── Factory methods (used by transition engine) ──

    pub(crate) fn new_sleeping(tick: u64) -> Self {
        Self::Occupied(OccupiedState::Lying(LyingState::Sleeping(SleepingData {
            entered_at_tick: tick,
            total_stillness_ticks: 0,
        })))
    }

    pub(crate) fn new_restless(tick: u64) -> Self {
        Self::Occupied(OccupiedState::Lying(LyingState::Restless(RestlessData {
            entered_at_tick: tick,
            peak_displacement: 0.0,
            prev_center: None,
        })))
    }

    pub(crate) fn new_trying_to_sit_up(tick: u64) -> Self {
        Self::Occupied(OccupiedState::Lying(LyingState::TryingToSitUp(SitUpData {
            head_elevation_started_at_tick: tick,
        })))
    }

    pub(crate) fn new_sitting_back() -> Self {
        Self::Occupied(OccupiedState::Sitting(SittingState::SittingBack))
    }

    pub(crate) fn new_sitting_edge() -> Self {
        Self::Occupied(OccupiedState::Sitting(SittingState::SittingEdge))
    }

    pub(crate) fn new_standing_edge() -> Self {
        Self::Occupied(OccupiedState::StandingEdge)
    }
}

// ── StateId builders (full hierarchical paths) ──────────────────

pub(crate) fn bed_root(bed_id: &str) -> StateId {
    StateId::new(bed_id)
}
pub(crate) fn id_empty(bed_id: &str) -> StateId {
    bed_root(bed_id).child(ID_EMPTY)
}
pub(crate) fn id_occupied(bed_id: &str) -> StateId {
    bed_root(bed_id).child(ID_OCCUPIED)
}
pub(crate) fn id_lying(bed_id: &str) -> StateId {
    id_occupied(bed_id).child(ID_LYING)
}
pub(crate) fn id_sleeping(bed_id: &str) -> StateId {
    id_lying(bed_id).child(ID_SLEEPING)
}
pub(crate) fn id_restless(bed_id: &str) -> StateId {
    id_lying(bed_id).child(ID_RESTLESS)
}
pub(crate) fn id_trying_to_sit_up(bed_id: &str) -> StateId {
    id_lying(bed_id).child(ID_TRYING_TO_SIT_UP)
}
pub(crate) fn id_sitting(bed_id: &str) -> StateId {
    id_occupied(bed_id).child(ID_SITTING)
}
pub(crate) fn id_sitting_back(bed_id: &str) -> StateId {
    id_sitting(bed_id).child(ID_SITTING_BACK)
}
pub(crate) fn id_sitting_edge(bed_id: &str) -> StateId {
    id_sitting(bed_id).child(ID_SITTING_EDGE)
}
pub(crate) fn id_standing_edge(bed_id: &str) -> StateId {
    id_occupied(bed_id).child(ID_STANDING_EDGE)
}

/// Map a leaf to its full StateId within a bed tree.
pub(crate) fn state_id_for_leaf(leaf: BedLeaf, bed_id: &str) -> StateId {
    match leaf {
        BedLeaf::Empty => id_empty(bed_id),
        BedLeaf::Sleeping => id_sleeping(bed_id),
        BedLeaf::Restless => id_restless(bed_id),
        BedLeaf::TryingToSitUp => id_trying_to_sit_up(bed_id),
        BedLeaf::SittingBack => id_sitting_back(bed_id),
        BedLeaf::SittingEdge => id_sitting_edge(bed_id),
        BedLeaf::StandingEdge => id_standing_edge(bed_id),
    }
}
