//! End-to-end seam test: synthetic pose → PoiLock → role → clinical.
//! ==================================================================
//! The unit tests in `mana-scene-clinical` inject `EntityRole` by hand
//! (`make_poi_person` sets `role = PersonPoi` directly), and the unit tests in
//! `poi_lock.rs` check posture consensus in isolation. Each half is covered;
//! the **seam between them** — does the role that scene₀ actually assigns drive
//! the clinical state machine as intended? — is not.
//!
//! This test drives the *real* chain: it builds `EntityV1`s with real COCO-17
//! pose keypoints (horizontal torso = lying, vertical torso = upright), runs
//! the real [`build_scene_msg`] (zone membership + `PoiLock` consensus + role
//! assignment), and feeds the resulting `SceneMsgV1` into the real
//! [`evaluate_all`]. No role is mocked.
//!
//! ## What it pins (two working paths, two seam findings)
//!
//! Working: a lone resident who lies down fires `PatientLyingDown`, and a
//! second person who enters while the resident is locked fires
//! `VisitorEntered` (suppression works).
//!
//! Seam findings (characterized, not yet fixed — the fix is a clinical/world
//! model design decision): for a **lone** occupant, `assign_role_with_poi_lock`
//! falls back to `PersonPoi` for anyone in the bed zone when no lock is held
//! (intentional degraded-mode rule, see `SPEC.md` §Prerequisites — "without
//! pose, gate `require_poi` on mere zone presence"). The consequence is that
//! posture does **not** gate a lone resident:
//!   1. a lone person merely *standing* in the bed zone fires `PatientLyingDown`;
//!   2. a lone resident *sitting up* (posture lost, still in zone) never fires
//!      `BedExitAttempt`, because `is_poi` only goes false via suppression by a
//!      second person.
//! These two tests lock in the current behavior so the eventual fix is a
//! deliberate, reviewed change rather than a silent one.

use crate::config::PoiLockConfig;
use crate::poi_lock::PoiLock;
use crate::roi::Zone;
use crate::role::build_scene_msg;

use mana_scene_clinical::config::ClinicalRule;
use mana_scene_clinical::rules::evaluate_all;
use mana_scene_clinical::state::SceneState;
use mana_types::entity::{EntityV1, KeypointWireV1};

const NS_PER_FRAME: i64 = 500_000_000; // 0.5 s/frame — well under MAX_PLAUSIBLE_DT_SECS

/// One bed zone covering most of the frame: rect at (0.1, 0.3), 0.8 × 0.6.
fn bed_zones() -> Vec<Zone> {
    vec![Zone::rect("bed".into(), 0.1, 0.3, 0.8, 0.6)]
}

/// The demo bed rule: posture-gated entry + exit-attempt + visitor detection,
/// with short confirmations so the test stays a handful of frames.
fn bed_rule() -> ClinicalRule {
    toml::from_str(
        r#"
        zone = "bed"
        on_enter = "PatientLyingDown"
        on_exit = "PatientLeftBed"
        entry_confirm_secs = 1.0
        exit_confirm_secs = 1.0
        require_poi = true
        exit_attempt_label = "BedExitAttempt"
        exit_attempt_confirm_secs = 1.0
        visitor_enter_label = "VisitorEntered"
        visitor_leave_label = "VisitorLeft"
        visitor_confirm_frames = 3
        "#,
    )
    .expect("valid bed rule")
}

fn kp(x: f32, y: f32) -> KeypointWireV1 {
    KeypointWireV1 {
        x,
        y,
        confidence: 1.0,
    }
}

/// A person lying down: wide bbox (aspect > 0.8) + horizontal torso
/// (shoulders and hips separated in x at the same y → torso ≈ 90° → in
/// [45°,135°]). Posture consensus = 3 votes → PoiLock will lock on it.
fn lying_person(track_id: u64) -> EntityV1 {
    let mut kps = [KeypointWireV1 {
        x: 0.0,
        y: 0.0,
        confidence: 0.0,
    }; 17];
    kps[5] = kp(0.40, 0.50); // L-shoulder
    kps[6] = kp(0.40, 0.54); // R-shoulder
    kps[11] = kp(0.60, 0.50); // L-hip
    kps[12] = kp(0.60, 0.54); // R-hip
    EntityV1 {
        track_id,
        cx: 0.5,
        cy: 0.52,
        w: 0.30,
        h: 0.18,
        confidence: 0.9,
        class_id: 0,
        keypoints: kps,
        ..Default::default()
    }
}

/// A person standing/sitting upright: tall bbox (aspect < 0.8) + vertical torso
/// (shoulders above hips → torso ≈ 0° → outside [45°,135°]). Posture consensus
/// = 1 vote → PoiLock never locks on it.
fn upright_person(track_id: u64) -> EntityV1 {
    let mut kps = [KeypointWireV1 {
        x: 0.0,
        y: 0.0,
        confidence: 0.0,
    }; 17];
    kps[5] = kp(0.48, 0.40); // L-shoulder
    kps[6] = kp(0.52, 0.40); // R-shoulder
    kps[11] = kp(0.48, 0.55); // L-hip
    kps[12] = kp(0.52, 0.55); // R-hip
    EntityV1 {
        track_id,
        cx: 0.5,
        cy: 0.45,
        w: 0.10,
        h: 0.30,
        confidence: 0.9,
        class_id: 0,
        keypoints: kps,
        ..Default::default()
    }
}

/// Drive one frame through the real seam and return the labels of any events.
fn step(
    poi_lock: &mut PoiLock,
    state: &mut SceneState,
    source_id: u32,
    frame: u64,
    entities: &[EntityV1],
) -> Vec<String> {
    let zones = bed_zones();
    let ts = (frame as i64 + 1) * NS_PER_FRAME;
    // scene₀: zone membership + PoiLock consensus + role assignment.
    let msg = build_scene_msg(
        entities,
        frame,
        ts,
        &zones,
        &crate::config::ZoneMembershipConfig::default(),
        &[0u8; 48],
        entities.len() as u8,
        poi_lock,
        None,
    );
    // scene₁: clinical state machine on the role-enriched scene.
    evaluate_all(&msg, state, source_id)
        .iter()
        .filter_map(label_of)
        .collect()
}

/// Decode a Custom event's 16-byte label into a trimmed String.
fn label_of(ev: &mana_types::event::SceneEventV1) -> Option<String> {
    let raw = ev.custom_event_label()?;
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    Some(String::from_utf8_lossy(&raw[..end]).into_owned())
}

fn fresh() -> (PoiLock, SceneState, u32) {
    let poi_lock = PoiLock::new(PoiLockConfig::default(), 0);
    let state = SceneState::new_single(&[bed_rule()]);
    (poi_lock, state, 0xABCD_1234)
}

/// WORKING PATH: a lone resident who genuinely lies down fires
/// `PatientLyingDown` through the full real pipeline (flat engine).
#[test]
fn flat_lone_lying_resident_fires_lyingdown() {
    let (mut lock, mut state, sid) = fresh();
    let mut seen: Vec<String> = Vec::new();
    let resident = lying_person(1);
    for f in 0..8 {
        seen.extend(step(
            &mut lock,
            &mut state,
            sid,
            f,
            std::slice::from_ref(&resident),
        ));
    }
    assert!(
        seen.iter().any(|l| l == "PatientLyingDown"),
        "lying resident should fire PatientLyingDown; got {seen:?}"
    );
}

/// SEAM FINDING #1 (flat model): a lone person merely *standing* in the bed zone
/// also fires `PatientLyingDown`. Posture does not gate a lone occupant — the role
/// falls back to `PersonPoi` (no lock held). This characterizes the flat engine
/// behavior. The HSM engine (mana-clinical-hsm) fixes this via posture gating.
#[test]
fn flat_lone_standing_person_fires_lyingdown() {
    let (mut lock, mut state, sid) = fresh();
    let mut seen: Vec<String> = Vec::new();
    let standing = upright_person(1);
    for f in 0..8 {
        seen.extend(step(
            &mut lock,
            &mut state,
            sid,
            f,
            std::slice::from_ref(&standing),
        ));
    }
    assert!(
        seen.iter().any(|l| l == "PatientLyingDown"),
        "FLAT MODEL: a lone standing person fires PatientLyingDown (posture not gated); got {seen:?}"
    );
}

/// SEAM FINDING #2 (flat model): a lone resident who lies down and then sits up
/// (posture lost, still in the bed zone) never fires `BedExitAttempt`. `is_poi`
/// only goes false via suppression by a second person. This characterizes the
/// flat engine behavior. The HSM engine fixes this via posture change detection.
#[test]
fn flat_lone_resident_sitting_up_no_exit_attempt() {
    let (mut lock, mut state, sid) = fresh();
    let mut seen: Vec<String> = Vec::new();
    // Lie down (locks + fires LyingDown).
    let lying = lying_person(1);
    for f in 0..8 {
        seen.extend(step(
            &mut lock,
            &mut state,
            sid,
            f,
            std::slice::from_ref(&lying),
        ));
    }
    assert!(
        seen.iter().any(|l| l == "PatientLyingDown"),
        "precondition: must lie down first"
    );
    // Same track sits up, stays in bed, for long enough to unlock and confirm.
    let upright = upright_person(1);
    for f in 8..24 {
        seen.extend(step(
            &mut lock,
            &mut state,
            sid,
            f,
            std::slice::from_ref(&upright),
        ));
    }
    assert!(
        !seen.iter().any(|l| l == "BedExitAttempt"),
        "FLAT MODEL: lone resident sitting up does not fire BedExitAttempt; got {seen:?}"
    );
}

/// WORKING PATH: with the resident locked (lying), a second person who enters
/// the bed zone is suppressed (`PersonSuppressed`) and fires `VisitorEntered`.
/// This is the multi-person branch where PoiLock posture *does* drive the seam.
#[test]
fn seam_second_person_fires_visitor_entered() {
    let (mut lock, mut state, sid) = fresh();
    let mut seen: Vec<String> = Vec::new();
    let resident = lying_person(1);
    // Lock onto the resident first (lock_in_frames = 5).
    for f in 0..8 {
        seen.extend(step(
            &mut lock,
            &mut state,
            sid,
            f,
            std::slice::from_ref(&resident),
        ));
    }
    assert!(
        seen.iter().any(|l| l == "PatientLyingDown"),
        "precondition: resident lying"
    );
    // Second person enters the bed zone, upright → suppressed.
    let visitor = upright_person(2);
    for f in 8..16 {
        let frame = [resident, visitor];
        seen.extend(step(&mut lock, &mut state, sid, f, &frame));
    }
    assert!(
        seen.iter().any(|l| l == "VisitorEntered"),
        "second person should fire VisitorEntered; got {seen:?}"
    );
}
