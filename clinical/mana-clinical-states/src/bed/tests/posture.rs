//! Posture domain tests — lying/sitting/standing substate transitions.
//!
//! Covers: Sleeping → Restless → TryingToSitUp → SittingBack/SittingEdge,
//! the pure `bed_transition` table, and HSM state_id paths.

use super::super::{occupancy::BedLeaf, transition::bed_transition, BedEvent, BedState};
use crate::hsm::HierarchicalState;
use crate::roi::{RoiDef, RoiKind};
use crate::test_helpers::{ctx_with_resident, empty_result, new_bed, test_guard};
use crate::{FsmId, Location, Posture, SceneEvent, StateMachine};

// ── Sleeping/Restless/TryingToSitUp ──

#[test]
fn sleeping_stays_sleeping_when_lying() {
    let mut bed = new_bed();
    let mut ctx = ctx_with_resident();
    ctx.set_resident_state(Posture::Lying, Location::InBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_sleeping());
    let events = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_sleeping());
    assert!(!events
        .iter()
        .any(|e| matches!(e, SceneEvent::StateChange { .. })));
}

#[test]
fn sleeping_to_trying_to_sit_up_when_sitting() {
    let mut bed = new_bed();
    let mut ctx = ctx_with_resident();
    ctx.set_resident_state(Posture::Lying, Location::InBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_sleeping());
    ctx.set_resident_state(Posture::Sitting, Location::SittingOnBed);
    let events = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_trying_to_sit_up());
    assert!(events
        .iter()
        .any(|e| matches!(e, SceneEvent::Alert { code, .. }
        if code == "GETTING_UP_ATTEMPT")));
}

#[test]
fn restless_to_trying_to_sit_up_when_sitting() {
    let mut bed = new_bed();
    let mut ctx = ctx_with_resident();
    ctx.set_resident_state(Posture::Lying, Location::InBed);
    let _ = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.bed_occupied());
    ctx.set_resident_state(Posture::Sitting, Location::SittingOnBed);
    let _ = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_trying_to_sit_up());
    ctx.set_resident_state(Posture::Lying, Location::InBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_restless());
    ctx.set_resident_state(Posture::Sitting, Location::SittingOnBed);
    let events = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_trying_to_sit_up());
    assert!(events
        .iter()
        .any(|e| matches!(e, SceneEvent::StateChange { to, .. }
        if to == "trying_to_sit_up")));
}

#[test]
fn trying_to_sit_up_to_sitting_back() {
    let roi = RoiDef {
        id: "bed_0".into(),
        camera: "main".into(),
        kind: RoiKind::Bed,
        x: 50,
        y: 100,
        w: 500,
        h: 600,
        polygon: None,
    };
    let mut bed = BedState::new(FsmId(0), "bed_0".into(), Some(roi), 3);
    bed.set_active(true);
    let mut ctx = ctx_with_resident();
    ctx.set_resident_state(Posture::Lying, Location::InBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_sleeping());
    ctx.set_resident_state(Posture::Sitting, Location::SittingOnBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_trying_to_sit_up());
    let events = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_sitting_back());
    assert!(events
        .iter()
        .any(|e| matches!(e, SceneEvent::StateChange { from, to, .. }
        if from == "trying_to_sit_up" && to == "sitting_back")));
}

#[test]
fn trying_to_sit_up_gives_up_back_to_restless() {
    let roi = RoiDef {
        id: "bed_0".into(),
        camera: "main".into(),
        kind: RoiKind::Bed,
        x: 50,
        y: 100,
        w: 500,
        h: 600,
        polygon: None,
    };
    let mut bed = BedState::new(FsmId(0), "bed_0".into(), Some(roi), 3);
    bed.set_active(true);
    let mut ctx = ctx_with_resident();
    ctx.set_resident_state(Posture::Lying, Location::InBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_sleeping());
    ctx.set_resident_state(Posture::Sitting, Location::SittingOnBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_trying_to_sit_up());
    ctx.set_resident_state(Posture::Lying, Location::InBed);
    let events = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_restless());
    assert!(events
        .iter()
        .any(|e| matches!(e, SceneEvent::StateChange { from, to, .. }
        if from == "trying_to_sit_up" && to == "restless")));
}

// ── SittingBack/SittingEdge/StandingEdge ──

#[test]
fn sitting_back_to_sitting_edge_when_no_overlap() {
    let roi = RoiDef {
        id: "bed_0".into(),
        camera: "main".into(),
        kind: RoiKind::Bed,
        x: 50,
        y: 200,
        w: 400,
        h: 300,
        polygon: None,
    };
    let mut bed = BedState::new(FsmId(0), "bed_0".into(), Some(roi), 3);
    bed.set_active(true);
    let mut ctx = ctx_with_resident();
    ctx.set_resident_state(Posture::Lying, Location::InBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    ctx.set_resident_state(Posture::Sitting, Location::SittingOnBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_sitting_back());
    ctx.update_detections(&vec![crate::BBox {
        x: 600,
        y: 500,
        w: 100,
        h: 150,
        conf: 0.9,
    }]);
    ctx.set_resident_state(Posture::Sitting, Location::InChair);
    let events = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_sitting_edge());
    assert!(events
        .iter()
        .any(|e| matches!(e, SceneEvent::StateChange { to, .. }
        if to == "sitting_edge")));
}

#[test]
fn sitting_back_to_sleeping_when_lying() {
    let roi = RoiDef {
        id: "bed_0".into(),
        camera: "main".into(),
        kind: RoiKind::Bed,
        x: 50,
        y: 100,
        w: 500,
        h: 600,
        polygon: None,
    };
    let mut bed = BedState::new(FsmId(0), "bed_0".into(), Some(roi), 3);
    bed.set_active(true);
    let mut ctx = ctx_with_resident();
    ctx.set_resident_state(Posture::Sitting, Location::SittingOnBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_sitting_back());
    ctx.set_resident_state(Posture::Lying, Location::InBed);
    let events = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_sleeping());
    assert!(events
        .iter()
        .any(|e| matches!(e, SceneEvent::StateChange { from, to, .. }
        if from == "sitting_back" && to == "sleeping")));
}

#[test]
fn sitting_edge_to_standing_edge_when_standing() {
    let roi = RoiDef {
        id: "bed_0".into(),
        camera: "main".into(),
        kind: RoiKind::Bed,
        x: 50,
        y: 100,
        w: 500,
        h: 600,
        polygon: None,
    };
    let mut bed = BedState::new(FsmId(0), "bed_0".into(), Some(roi), 3);
    bed.set_active(true);
    let mut ctx = ctx_with_resident();
    ctx.set_resident_state(Posture::Sitting, Location::SittingOnBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_sitting_back() || bed.state.is_sitting_edge());
    ctx.set_resident_state(Posture::Standing, Location::Unknown);
    let events = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_empty());
    assert!(events
        .iter()
        .any(|e| matches!(e, SceneEvent::Alert { code, .. }
        if code == "BED_EXIT")));
}

// ── Pure transition table ──

#[test]
fn hsm_transition_is_pure() {
    assert_eq!(
        bed_transition(
            BedLeaf::Empty,
            &BedEvent::Observation {
                posture: Posture::Lying,
                location: Location::InBed,
            },
            true
        ),
        Some(BedLeaf::Sleeping)
    );
    assert_eq!(
        bed_transition(
            BedLeaf::Sleeping,
            &BedEvent::Observation {
                posture: Posture::Sitting,
                location: Location::SittingOnBed,
            },
            true
        ),
        Some(BedLeaf::TryingToSitUp)
    );
    assert_eq!(
        bed_transition(
            BedLeaf::Sleeping,
            &BedEvent::Observation {
                posture: Posture::Lying,
                location: Location::InBed,
            },
            true
        ),
        None
    );
    assert_eq!(
        bed_transition(
            BedLeaf::TryingToSitUp,
            &BedEvent::Observation {
                posture: Posture::Sitting,
                location: Location::InChair,
            },
            false
        ),
        Some(BedLeaf::Empty)
    );
    assert_eq!(
        bed_transition(
            BedLeaf::SittingBack,
            &BedEvent::Observation {
                posture: Posture::Sitting,
                location: Location::SittingOnBed,
            },
            true
        ),
        None
    );
    assert_eq!(
        bed_transition(
            BedLeaf::SittingBack,
            &BedEvent::Observation {
                posture: Posture::Lying,
                location: Location::InBed,
            },
            true
        ),
        Some(BedLeaf::Sleeping)
    );
    assert_eq!(
        bed_transition(
            BedLeaf::SittingEdge,
            &BedEvent::Observation {
                posture: Posture::Standing,
                location: Location::Unknown,
            },
            false
        ),
        Some(BedLeaf::Empty)
    );
    assert_eq!(
        bed_transition(
            BedLeaf::StandingEdge,
            &BedEvent::Observation {
                posture: Posture::Standing,
                location: Location::Unknown,
            },
            false
        ),
        None
    );
    assert_eq!(
        bed_transition(
            BedLeaf::StandingEdge,
            &BedEvent::Observation {
                posture: Posture::Sitting,
                location: Location::InChair,
            },
            false
        ),
        Some(BedLeaf::Empty)
    );
    assert_eq!(
        bed_transition(
            BedLeaf::Sleeping,
            &BedEvent::TimerElapsed {
                timer_id: crate::timers::well_known::stillness_duration(),
            },
            false
        ),
        None
    );
    assert_eq!(
        bed_transition(BedLeaf::Sleeping, &BedEvent::Vacated, false),
        Some(BedLeaf::Empty)
    );
    assert_eq!(
        bed_transition(BedLeaf::Empty, &BedEvent::Vacated, false),
        None
    );
}

#[test]
fn hsm_state_id_returns_full_path() {
    let bed = BedState::new(FsmId(0), "bed_0".into(), None, 3);
    assert_eq!(bed.state_id().path, vec!["bed_0", "empty"]);
}

#[test]
fn hsm_state_id_sleeping_returns_deep_path() {
    let mut bed = new_bed();
    let mut ctx = ctx_with_resident();
    ctx.set_resident_state(Posture::Lying, Location::InBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_sleeping());
    assert_eq!(
        bed.state_id().path,
        vec!["bed_0", "occupied", "lying", "sleeping"]
    );
}
