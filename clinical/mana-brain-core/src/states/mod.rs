//! FSM tree — re-exports from `mana-clinical-states` (canonical domain library).
//!
//! All state machines, timers, and types live in one place.
//! brain-core depends on clinical-states, not the other way around.
//! The files under `src/states/` are dead code scheduled for removal (B1-T4).

// ── Public modules (forwarded) ─────────────────────────────────

pub use mana_clinical_states::bed;
pub use mana_clinical_states::capability;
pub use mana_clinical_states::context;
pub use mana_clinical_states::fsm_context;
pub use mana_clinical_states::hsm;
pub use mana_clinical_states::rails;
pub use mana_clinical_states::resident;
pub use mana_clinical_states::room;
pub use mana_clinical_states::spatial;
pub use mana_clinical_states::sustained_alert;
pub use mana_clinical_states::timers;
pub use mana_clinical_states::tree;

// ── Types re-exported ──────────────────────────────────────────

pub use mana_clinical_states::SceneContext;
pub use mana_clinical_states::SceneEvent;
pub use mana_clinical_states::SustainedAlert;
pub use mana_clinical_states::{BBox, Keypoint, Location, Posture};
pub use mana_clinical_states::{
    ChannelKind, Guard, GuardId, GuardPolicy, PerceptionKey, PerceptionRequest,
};
pub use mana_clinical_states::{DomainContext, DomainContextMut};
pub use mana_clinical_states::{DynFsm, FsmId, StateMachine};

// ── Perception result types (re-exported from mana-fsm) ──

pub use mana_fsm::perception::{
    ClassPrediction, Contour, Detection, PerceptionResult, SegmentMask,
};

// ── Re-export integrity test ───────────────────────────────────
//
// Compiled as part of `cargo test -p mana-brain-core`.  If any of
// these type paths fail to resolve, a new type was added to
// `mana-clinical-states` without being forwarded here — the build
// breaks and the dev updates this module.
//
// This is a compile-time-only test; #[test] is used so we never lose
// the types from the dependency closure (rustc strips unused generics).

#[cfg(test)]
mod re_export_integrity {
    #![allow(unused_imports, unused_variables)]

    // These come from `super::*` (the re-exports above).
    use super::*;

    // These are additional public items from clinical-states that
    // external consumers of `crate::states` should be able to reach
    // through sub-module imports.
    use mana_clinical_states::bed::occupancy::{bed_phase, BedPhase};
    use mana_clinical_states::classify_posture;
    use mana_clinical_states::classify_posture_with;
    use mana_clinical_states::spatial_location;
    use mana_clinical_states::timers::well_known;
    use mana_clinical_states::timers::{
        CompositeCondition, TimerCondition, TimerDef, TimerId, TimerKind, TimerRegistry, TimerScope,
    };
    use mana_clinical_states::tree::{DagEntry, FsmTree};
    use mana_clinical_states::Capabilities;
    use mana_clinical_states::PostureThresholds;

    #[test]
    fn re_exports_compile() {
        // If any `use` statement above fails to resolve, this test
        // won't compile — signaling that a new type was added to
        // clinical-states without being forwarded in this module.

        // Anchor some types so rustc doesn't strip them.
        let _gid = GuardId("x".into());
        let _policy = GuardPolicy::Once;
        let _pkey = PerceptionKey {
            model_id: "m".into(),
            roi_id: "".into(),
            stream_id: "s".into(),
        };
        let _fid = FsmId(0);
        let _result: PerceptionResult = Default::default();
        let _bbox = BBox {
            x: 0,
            y: 0,
            w: 1,
            h: 1,
            conf: 1.0,
        };
        let _event = SceneEvent::SystemStatus {
            mode: "".into(),
            health_summary: None,
        };
        let _sa = SustainedAlert::new(3);

        // Sub-module exports (anchored via usage).
        let _ = bed_phase;
        let _ = classify_posture;
        let _ = classify_posture_with;
        let _ = spatial_location;
        let _ = well_known::edge_duration;
    }
}
