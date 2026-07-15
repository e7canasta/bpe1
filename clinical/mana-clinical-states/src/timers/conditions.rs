//! Pre-built condition functions for common clinical timers.
//!
//! Each function is a pure predicate `&SceneContext → bool` —
//! independently testable and usable as a [`TimerCondition`](super::id::TimerCondition).

use crate::SceneContext;
use crate::{Location, Posture};

// ── Scene ──

/// True during sleep hours (22:00–07:00).
#[must_use]
pub fn is_night(ctx: &SceneContext) -> bool {
    ctx.temporal().phase_of_day == crate::context::PhaseOfDay::SleepHours
}

/// True when in Alert mode.
#[must_use]
pub fn is_alert_mode(ctx: &SceneContext) -> bool {
    ctx.mode() == mana_fsm::system::SystemMode::Alert
}

// ── Person posture ──

/// Resident is standing.
#[must_use]
pub fn is_standing(ctx: &SceneContext) -> bool {
    ctx.resident_posture() == Posture::Standing
}

/// Resident is lying.
#[must_use]
pub fn is_lying(ctx: &SceneContext) -> bool {
    ctx.resident_posture() == Posture::Lying
}

/// Resident is on the floor (lying outside bed).
#[must_use]
pub fn is_on_floor(ctx: &SceneContext) -> bool {
    ctx.resident_location() == Location::OnFloor
}

// ── Bed ──

/// First bed is occupied.
#[must_use]
pub fn bed_occupied(ctx: &SceneContext) -> bool {
    ctx.bed_occupied()
}

/// Resident is sitting at the bed edge.
#[must_use]
pub fn resident_at_edge(ctx: &SceneContext) -> bool {
    ctx.resident_at_edge()
}

// ── Room ──

/// Room has exactly one person (resident present).
#[must_use]
pub fn resident_present(ctx: &SceneContext) -> bool {
    ctx.person_count() == 1
}

/// Room is empty.
#[must_use]
pub fn room_empty(ctx: &SceneContext) -> bool {
    ctx.person_count() == 0
}

/// Room has multiple people (staff + resident, or visitors).
#[must_use]
pub fn multiple_persons(ctx: &SceneContext) -> bool {
    ctx.person_count() >= 2
}

// ── Bed substates ──

/// Resident is in Sleeping substate (Lying + still).
#[must_use]
pub fn is_sleeping(ctx: &SceneContext) -> bool {
    ctx.bed_leaf() == "sleeping"
}

/// Resident is in Restless substate (Lying + moving).
#[must_use]
pub fn is_restless(ctx: &SceneContext) -> bool {
    ctx.bed_leaf() == "restless"
}
