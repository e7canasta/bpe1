//! Shared test helpers for FSM unit tests.
//!
//! Each test module used to duplicate these functions.
//! They're gathered here to reduce copy-paste and keep tests focused
//! on what they're actually asserting.

#![cfg(test)]

use super::{BBox, FsmId, GuardId, PerceptionResult, SceneContext, StateMachine};

/// A default PerceptionResult with no detections — used when feeding derived FSMs
/// that read from SceneContext instead of consuming raw perception output.
pub(crate) fn empty_result() -> PerceptionResult {
    PerceptionResult::default()
}

/// SceneContext pre-populated with one resident person.
pub(crate) fn ctx_with_resident() -> SceneContext {
    let mut ctx = SceneContext::new(Default::default());
    ctx.update_detections(&vec![make_bbox(100, 200, 300, 500, 0.9)]);
    ctx
}

/// SceneContext pre-populated with zero persons.
pub(crate) fn ctx_empty() -> SceneContext {
    SceneContext::new(Default::default())
}

/// Create a new active BedState with default threshold.

pub(crate) fn new_bed() -> crate::bed::BedState {
    let mut bed = crate::bed::BedState::new(FsmId(0), "bed_0".into(), None, 3);
    bed.set_active(true);
    bed
}

// ── BBox builders ────────────────────────────────────────────

pub(crate) fn make_bbox(x: u32, y: u32, w: u32, h: u32, conf: f32) -> BBox {
    BBox { x, y, w, h, conf }
}

use std::sync::LazyLock;

/// Convenience guard id for feeding derived FSMs.
static TEST_GUARD_ID: LazyLock<GuardId> = LazyLock::new(|| GuardId("test".into()));
pub(crate) fn test_guard() -> &'static GuardId {
    &TEST_GUARD_ID
}
