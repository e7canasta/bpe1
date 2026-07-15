//! Edge domain tests — sustained edge alert, getting-up phase, HSM hooks.
//!
//! Covers: getting-up progression (WasLying→WasSittingUp→Edge), sustained
//! edge alert with re-arming, state-local data lifecycle, and displacement tracking.

use super::super::BedState;
use crate::roi::{RoiDef, RoiKind};
use crate::test_helpers::{ctx_with_resident, empty_result, make_bbox, new_bed, test_guard};
use crate::{BBox, FsmId, Location, Posture, SceneEvent, StateMachine};

// ── Getting-up progression ──

#[test]
fn getting_up_progression_lying_to_sitting_to_edge() {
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
    let events1 = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_trying_to_sit_up());
    assert!(events1
        .iter()
        .any(|e| matches!(e, SceneEvent::Alert { code, .. }
        if code == "GETTING_UP_ATTEMPT")));
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_sitting_back());
    ctx.update_detections(&vec![BBox {
        x: 600,
        y: 300,
        w: 120,
        h: 200,
        conf: 0.9,
    }]);
    ctx.set_resident_state(Posture::Sitting, Location::InChair);
    let events2 = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_sitting_edge());
    assert!(events2
        .iter()
        .any(|e| matches!(e, SceneEvent::Alert { code, detail, .. }
        if code == "GETTING_UP_ATTEMPT" && detail.as_ref().map_or(false, |d| d.contains("progression")))));
}

#[test]
fn getting_up_path_resets_on_lying() {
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
    ctx.set_resident_state(Posture::Sitting, Location::SittingOnBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_trying_to_sit_up());
    ctx.set_resident_state(Posture::Lying, Location::InBed);
    let events = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_restless());
    assert!(!events
        .iter()
        .any(|e| matches!(e, SceneEvent::Alert { code, detail, .. }
        if code == "GETTING_UP_ATTEMPT" && detail.as_ref().map_or(false, |d| d.contains("progression")))));
}

#[test]
fn getting_up_edge_sustained() {
    let roi = RoiDef {
        id: "bed_0".into(),
        camera: "main".into(),
        kind: RoiKind::Bed,
        x: 500,
        y: 500,
        w: 100,
        h: 100,
        polygon: None,
    };
    let mut bed = BedState::new(FsmId(0), "bed_0".into(), Some(roi), 3);
    bed.set_active(true);
    let mut ctx = ctx_with_resident();
    ctx.set_resident_state(Posture::Sitting, Location::InChair);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_sitting_edge());
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    let events = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(events
        .iter()
        .any(|e| matches!(e, SceneEvent::Alert { code, .. }
        if code == "GETTING_UP_ATTEMPT")));
}

// ── Sustained edge alert ──

#[test]
fn sustained_edge_alert_uses_ge_not_eq() {
    let roi = RoiDef {
        id: "bed_0".into(),
        camera: "main".into(),
        kind: RoiKind::Bed,
        x: 0,
        y: 0,
        w: 800,
        h: 800,
        polygon: None,
    };
    let mut bed = BedState::new(FsmId(0), "bed_0".into(), Some(roi), 3);
    bed.set_active(true);
    let mut ctx = ctx_with_resident();
    ctx.set_resident_state(Posture::Sitting, Location::InBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_sitting_back());
    ctx.update_detections(&vec![make_bbox(900, 50, 50, 50, 0.9)]);
    ctx.set_resident_state(Posture::Sitting, Location::Unknown);
    let events = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_sitting_edge());
    assert!(events
        .iter()
        .any(|e| matches!(e, SceneEvent::StateChange { .. })));
    assert!(!events
        .iter()
        .any(|e| matches!(e, SceneEvent::Alert { code, .. } if code == "GETTING_UP_ATTEMPT")));
    ctx.update_detections(&vec![make_bbox(900, 50, 50, 50, 0.9)]);
    ctx.set_resident_state(Posture::Sitting, Location::Unknown);
    let events = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(!events
        .iter()
        .any(|e| matches!(e, SceneEvent::Alert { code, .. } if code == "GETTING_UP_ATTEMPT")));
    ctx.update_detections(&vec![make_bbox(900, 50, 50, 50, 0.9)]);
    ctx.set_resident_state(Posture::Sitting, Location::Unknown);
    let events = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(!events
        .iter()
        .any(|e| matches!(e, SceneEvent::Alert { code, .. } if code == "GETTING_UP_ATTEMPT")));
    ctx.update_detections(&vec![make_bbox(900, 50, 50, 50, 0.9)]);
    ctx.set_resident_state(Posture::Sitting, Location::Unknown);
    let events = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, SceneEvent::Alert { code, .. } if code == "GETTING_UP_ATTEMPT")),
        "sustained edge alert should fire at tick 4 (ticks=3 sustained)"
    );
    ctx.update_detections(&vec![make_bbox(900, 50, 50, 50, 0.9)]);
    ctx.set_resident_state(Posture::Sitting, Location::Unknown);
    let events = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, SceneEvent::Alert { code, .. } if code == "GETTING_UP_ATTEMPT")),
        "should not re-fire at tick 5"
    );
}

#[test]
fn edge_alert_re_arms_after_leaving_edge() {
    let roi = RoiDef {
        id: "bed_0".into(),
        camera: "main".into(),
        kind: RoiKind::Bed,
        x: 0,
        y: 0,
        w: 800,
        h: 800,
        polygon: None,
    };
    let mut bed = BedState::new(FsmId(0), "bed_0".into(), Some(roi), 2);
    bed.set_active(true);
    let mut ctx = ctx_with_resident();
    ctx.set_resident_state(Posture::Sitting, Location::InBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    ctx.update_detections(&vec![make_bbox(900, 50, 50, 50, 0.9)]);
    ctx.set_resident_state(Posture::Sitting, Location::Unknown);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_sitting_edge());
    ctx.update_detections(&vec![make_bbox(900, 50, 50, 50, 0.9)]);
    ctx.set_resident_state(Posture::Sitting, Location::Unknown);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    ctx.update_detections(&vec![make_bbox(900, 50, 50, 50, 0.9)]);
    ctx.set_resident_state(Posture::Sitting, Location::Unknown);
    let events = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, SceneEvent::Alert { code, .. } if code == "GETTING_UP_ATTEMPT")),
        "first alert fires at tick 2"
    );
    assert!(bed.edge_alert_fired, "guard set after firing");
    ctx.set_resident_state(Posture::Standing, Location::Unknown);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_empty());
    assert!(!bed.edge_alert_fired, "guard resets when leaving edge");
    ctx.update_detections(&vec![make_bbox(100, 200, 300, 500, 0.9)]);
    ctx.set_resident_state(Posture::Sitting, Location::InBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_sitting_back());
    ctx.update_detections(&vec![make_bbox(900, 50, 50, 50, 0.9)]);
    ctx.set_resident_state(Posture::Sitting, Location::Unknown);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_sitting_edge());
    ctx.update_detections(&vec![make_bbox(900, 50, 50, 50, 0.9)]);
    ctx.set_resident_state(Posture::Sitting, Location::Unknown);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    ctx.update_detections(&vec![make_bbox(900, 50, 50, 50, 0.9)]);
    ctx.set_resident_state(Posture::Sitting, Location::Unknown);
    let events = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, SceneEvent::Alert { code, .. } if code == "GETTING_UP_ATTEMPT")),
        "re-armed alert fires again"
    );
}

// ── HSM hooks ──

#[test]
fn hsm_entry_empty_emits_bed_exit() {
    let mut bed = new_bed();
    let mut ctx = ctx_with_resident();
    ctx.set_resident_state(Posture::Lying, Location::InBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_sleeping());
    ctx.set_resident_state(Posture::Standing, Location::Unknown);
    let events = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_empty());
    assert!(events
        .iter()
        .any(|e| matches!(e, SceneEvent::Alert { code, .. }
        if code == "BED_EXIT")));
}

// ── State-local data (embedded in enum, not Option fields) ──

#[test]
fn state_local_data_initialized_on_entry() {
    let mut bed = new_bed();
    let mut ctx = ctx_with_resident();
    ctx.set_resident_state(Posture::Lying, Location::InBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.sleeping_data().is_some());
    assert!(bed.state.restless_data().is_none());
}

#[test]
fn restless_data_cleared_on_empty() {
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
    ctx.set_resident_state(Posture::Sitting, Location::SittingOnBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    ctx.set_resident_state(Posture::Lying, Location::InBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_restless());
    assert!(bed.state.restless_data().is_some());
    assert!(bed.state.sleeping_data().is_none());
    ctx.set_resident_state(Posture::Standing, Location::Unknown);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_empty());
    assert!(bed.state.restless_data().is_none());
    assert!(bed.state.sleeping_data().is_none());
}

#[test]
fn peak_displacement_increases_when_bbox_moves() {
    let roi = RoiDef {
        id: "bed_0".into(),
        camera: "main".into(),
        kind: RoiKind::Bed,
        x: 0,
        y: 0,
        w: 800,
        h: 800,
        polygon: None,
    };
    let mut bed = BedState::new(FsmId(0), "bed_0".into(), Some(roi), 3);
    bed.set_active(true);
    let mut ctx = ctx_with_resident();
    ctx.set_resident_state(Posture::Lying, Location::InBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_sleeping());
    assert!(bed.state.restless_data().is_none());
    ctx.set_resident_state(Posture::Sitting, Location::SittingOnBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_trying_to_sit_up());
    ctx.set_resident_state(Posture::Lying, Location::InBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_restless());
    assert!(bed.state.restless_data().is_some());
    ctx.update_detections(&vec![make_bbox(100, 200, 300, 500, 0.9)]);
    ctx.set_resident_state(Posture::Lying, Location::InBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    let peak0 = bed.state.restless_data().unwrap().peak_displacement;
    assert_eq!(peak0, 0.0, "first tick has no prev_center");
    ctx.update_detections(&vec![make_bbox(300, 200, 300, 500, 0.9)]);
    ctx.set_resident_state(Posture::Lying, Location::InBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    let peak1 = bed.state.restless_data().unwrap().peak_displacement;
    assert!(
        peak1 >= 199.0 && peak1 <= 201.0,
        "200px horizontal jump, got peak={peak1}"
    );
    ctx.update_detections(&vec![make_bbox(310, 200, 300, 500, 0.9)]);
    ctx.set_resident_state(Posture::Lying, Location::InBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    let peak2 = bed.state.restless_data().unwrap().peak_displacement;
    assert!(
        peak2 >= 199.0 && peak2 <= 201.0,
        "peak should persist, got peak={peak2}"
    );
}
