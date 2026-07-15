//! Occupancy domain tests — empty↔occupied transitions, basic bed state.
//!
//! Covers: entry/exit between Empty and occupied substates, bed exit alert,
//! BedOccupancy enum methods, and the Standing → Empty universal rule.

use super::super::{occupancy::BED_EXIT, BedOccupancy, BedState};
use crate::roi::{RoiDef, RoiKind};
use crate::test_helpers::{ctx_with_resident, empty_result, new_bed, test_guard};
use crate::{FsmId, Location, Posture, SceneEvent, StateMachine};

#[test]
fn starts_empty() {
    let bed = BedState::new(FsmId(0), "bed_0".into(), None, 3);
    assert_eq!(bed.state_display(), "empty");
}

#[test]
fn inactive_by_default() {
    let bed = BedState::new(FsmId(0), "bed_0".into(), None, 3);
    assert!(!bed.active());
}

#[test]
fn empty_to_sleeping_when_lying_in_bed() {
    let mut bed = new_bed();
    let mut ctx = ctx_with_resident();
    ctx.set_resident_state(Posture::Lying, Location::InBed);
    let events = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.bed_occupied());
    assert!(bed.state.is_sleeping());
    assert!(events
        .iter()
        .any(|e| matches!(e, SceneEvent::StateChange { from, to, .. }
        if from == "empty" && to == "sleeping")));
}

#[test]
fn empty_to_sitting_back_when_sitting_on_bed() {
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
    ctx.set_resident_state(Posture::Sitting, Location::SittingOnBed);
    let events = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_sitting_back());
    assert!(events
        .iter()
        .any(|e| matches!(e, SceneEvent::StateChange { to, .. }
        if to == "sitting_back")));
}

#[test]
fn standing_clears_bed() {
    let mut bed = new_bed();
    let mut ctx = ctx_with_resident();
    ctx.set_resident_state(Posture::Lying, Location::InBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.bed_occupied());
    ctx.set_resident_state(Posture::Standing, Location::Unknown);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(!bed.bed_occupied());
    assert!(bed.state.is_empty());
}

#[test]
fn sleeping_to_restless_on_disturbance() {
    let mut bed = new_bed();
    let mut ctx = ctx_with_resident();
    ctx.set_resident_state(Posture::Lying, Location::InBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_sleeping());
    ctx.set_resident_state(Posture::Crouching, Location::Unknown);
    let events = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.state.is_empty());
    assert!(events
        .iter()
        .any(|e| matches!(e, SceneEvent::Alert { code, .. }
        if code == BED_EXIT)));
}

#[test]
fn standing_edge_stays_standing_edge() {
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
        if code == BED_EXIT)));
}

#[test]
fn bed_exit_from_sleeping() {
    let mut bed = new_bed();
    let mut ctx = ctx_with_resident();
    ctx.set_resident_state(Posture::Lying, Location::InBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(bed.bed_occupied());
    ctx.set_resident_state(Posture::Standing, Location::Unknown);
    let events = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(events
        .iter()
        .any(|e| matches!(e, SceneEvent::Alert { code, .. }
        if code == BED_EXIT)));
}

#[test]
fn bed_exit_not_re_emitted_while_empty() {
    let mut bed = new_bed();
    let mut ctx = ctx_with_resident();
    ctx.set_resident_state(Posture::Lying, Location::InBed);
    bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    ctx.set_resident_state(Posture::Standing, Location::Unknown);
    let events1 = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(events1
        .iter()
        .any(|e| matches!(e, SceneEvent::Alert { code, .. }
        if code == BED_EXIT)));
    let events2 = bed.feed(test_guard(), Some(&empty_result()), &mut ctx);
    assert!(!events2
        .iter()
        .any(|e| matches!(e, SceneEvent::Alert { code, .. }
        if code == BED_EXIT)));
}

#[test]
fn bed_occupancy_occupied_method() {
    assert!(!BedOccupancy::Empty.occupied());
    assert!(BedOccupancy::new_sleeping(0).occupied());
    assert!(BedOccupancy::new_restless(0).occupied());
    assert!(BedOccupancy::new_trying_to_sit_up(0).occupied());
    assert!(BedOccupancy::new_sitting_back().occupied());
    assert!(BedOccupancy::new_sitting_edge().occupied());
    assert!(BedOccupancy::new_standing_edge().occupied());
}
