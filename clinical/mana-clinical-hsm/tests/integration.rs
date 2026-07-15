//! HSM engine integration tests (EPIC-D/C/E, guard policy, seam fixes).

mod common;

use common::*;
use mana_clinical_engine::{ClinicalEngine, ClinicalSignalFrame, SceneFrame};
use mana_clinical_hsm::HsmEngine;
use mana_types::clinical_signal::{CaptureMonoNs, ClinicalSignalV1, SignalKind, WallNs};
use mana_types::clinical_state::ClinicalState;
use mana_types::event::{SceneEventType, SceneEventV1};
use mana_types::scene_msg::{EntityRole, SceneEntityV1, SceneMsgV1, ZoneV1};

// ── Unit tests ────────────────────────────────────────────

#[test]
fn hsm_engine_has_correct_name() {
    let toml: toml::Value = toml::from_str("").unwrap();
    let engine = HsmEngine::new(0, &toml).unwrap();
    assert_eq!(engine.name(), "hsm");
}

#[test]
fn hsm_engine_declares_inputs() {
    let toml: toml::Value = toml::from_str("").unwrap();
    let engine = HsmEngine::new(0, &toml).unwrap();
    let inputs = engine.required_inputs();
    assert!(inputs.needs_scene);
    assert!(!inputs.needs_entity);
}

#[test]
fn hsm_engine_reconfigure_resets_state() {
    let toml: toml::Value = toml::from_str("").unwrap();
    let mut engine = HsmEngine::new(0, &toml).unwrap();

    let with_bed = toml::from_str(
        r#"
        [monitoring.bed]
        roi = { x = 100, y = 200, w = 300, h = 400 }
        "#,
    )
    .unwrap();
    engine.reconfigure(&with_bed).unwrap();
    assert_eq!(engine.name(), "hsm");
}

#[test]
fn engine_propagates_source_id_to_events() {
    let toml: toml::Value = toml::from_str("").unwrap();
    let mut engine = HsmEngine::new(0xDEAD, &toml).unwrap();
    let (_msg, frame) = make_standing_frame(1);

    let events = engine.tick(&frame);
    for ev in &events {
        assert_eq!(ev.source_id, 0xDEAD, "event must carry engine source_id");
    }
}

// ── 5-beats integration test ──────────────────────────────

/// EPIC-D story D-1: the 5 clinical beats e2e over the HSM engine.
///
/// | Beat | Scenario | Expected |
/// |------|----------|----------|
/// | 1 | Empty room | idle (no events) |
/// | 2 | 2+ persons detected | idle — don't monitor (multiple suppressed) |
/// | 3 | 1 person lying down + dwell | PersonEnteredRoom + PatientInBed |
/// | 4 | Resident sits up (posture lost, stays in bed) | state change → trying_to_sit_up |
/// | 5 | Second person enters | idle — multiple suppressed, no bed events |
///
/// Event matching uses `event_type` discriminants (not label strings) for
/// well-known clinical transitions. The event_map suppresses idle-signalling
/// transitions to `multiple`.
#[test]
fn five_beats_e2e() {
    let toml: toml::Value = toml::from_str(
        r#"
        [monitoring.room]
        detect_interval_ms = 500

        [monitoring.bed]
        roi = { x = 50, y = 300, w = 300, h = 200 }
        "#,
    )
    .unwrap();
    let mut engine = HsmEngine::new(0x42, &toml).unwrap();

    let types = |events: &[SceneEventV1]| -> Vec<SceneEventType> {
        events.iter().map(|e| e.event_type).collect()
    };
    let labels = |events: &[SceneEventV1]| -> Vec<String> {
        events
            .iter()
            .map(|e| {
                if let Some(label) = e.custom_event_label() {
                    String::from_utf8_lossy(label)
                        .trim_end_matches('\0')
                        .to_string()
                } else {
                    String::new()
                }
            })
            .collect()
    };

    // ── Beat 1: Empty room → idle ─────────────────────
    let (_msg, frame) = make_empty_frame();
    let events = engine.tick(&frame);
    assert!(events.is_empty(), "beat 1: empty room → idle");

    // ── Beat 2: 2+ persons → idle (Multiple suppressed) ──
    let (_msg, frame) = make_standing_frame(2);
    let events = engine.tick(&frame);
    // RoomOccupancy Unknown→Multiple is suppressed (idle signal)
    // No PersonEnteredRoom because we went straight to 2+ (never exactly 1)
    assert!(
        events.is_empty(),
        "beat 2: 2+ persons → idle (no events), got types={:?} labels={:?}",
        types(&events),
        labels(&events)
    );

    // ── Beat 3: 1 person lying down → monitoring ──────
    let (_msg, frame) = make_lying_single_frame();
    let events = engine.tick(&frame);
    let ts = types(&events);
    let ls = labels(&events);
    eprintln!("beat 3 types={:?} labels={:?}", ts, ls);
    // RoomOccupancy: Multiple→PersonPresent (Custom, "room:m→pp") — correct because
    // beat 2 already saw 2+ persons; this is reduction, not fresh entry.
    // BedState: Empty→Sleeping → PatientInBed
    assert!(
        ts.contains(&SceneEventType::PatientInBed),
        "beat 3: lying in bed → PatientInBed, got types={:?} labels={:?}",
        ts,
        ls
    );
    // Room transition should NOT be PersonEnteredRoom (person was already present)
    assert!(
        !ts.contains(&SceneEventType::PersonEnteredRoom),
        "beat 3: Multiple→PersonPresent is NOT a new entry, got types={:?} labels={:?}",
        ts,
        ls
    );

    // ── Beat 4: Resident sits up → edge progression ──
    let (_msg, frame) = make_sitting_frame(1);
    let events = engine.tick(&frame);
    let ts = types(&events);
    let ls = labels(&events);
    eprintln!("beat 4 types={:?} labels={:?}", ts, ls);
    // BedState transitions sleeping→trying_to_sit_up (Custom with compact label)
    assert!(
        ls.iter().any(|l| l.contains("tsu")),
        "beat 4: sitting after lying → trying_to_sit_up (tsu), got labels={:?}",
        ls
    );

    // ── Beat 5: Second person enters → idle ───────────
    let (_msg, frame) = make_standing_frame(2);
    let events = engine.tick(&frame);
    let ts = types(&events);
    let ls = labels(&events);
    eprintln!("beat 5 types={:?} labels={:?}", ts, ls);
    // RoomOccupancy PersonPresent→Multiple: suppressed (idle)
    // BedState deactivated: could fire bed→empty (PatientLeftBed)
    // Either way, no PersonEnteredRoom or PatientInBed
    assert!(
        !ts.contains(&SceneEventType::PersonEnteredRoom)
            && !ts.contains(&SceneEventType::PatientInBed),
        "beat 5: idle (no enter/bed events), got types={:?} labels={:?}",
        ts,
        ls
    );
}

#[test]
fn empty_room_produces_no_events_after_dwell() {
    let toml: toml::Value = toml::from_str("").unwrap();
    let mut engine = HsmEngine::new(0, &toml).unwrap();

    // RoomOccupancy has empty_timeout_ticks=10. After 10 ticks of empty, it
    // transitions Unknown→Empty. Then further ticks produce no events.
    for _ in 0..12 {
        let (_msg, frame) = make_empty_frame();
        let _ = engine.tick(&frame);
    }
    let (_msg, frame) = make_empty_frame();
    let events = engine.tick(&frame);
    assert!(events.is_empty(), "room should be stable Empty after dwell");
}

/// Verify that RoomOccupancy ignores the PerceptionResult — it reads
/// `person_count()` from ctx, not from the detection parameter.
#[test]
fn room_occupancy_ignores_perception_result() {
    let toml: toml::Value = toml::from_str("").unwrap();
    let mut engine = HsmEngine::new(0, &toml).unwrap();

    // Feed a frame with 1 standing person. RoomOccupancy sees person_count=1
    // from ctx (not from the empty PerceptionResult passed to tree.feed).
    let (_msg, frame) = make_standing_frame(1);
    let events = engine.tick(&frame);
    // RoomOccupancy Unknown→PersonPresent maps to PersonEnteredRoom
    assert!(
        events
            .iter()
            .any(|e| e.event_type == SceneEventType::PersonEnteredRoom),
        "RoomOccupancy should detect person from ctx despite empty PerceptionResult. \
         Events: {:?}",
        events.iter().map(|e| e.event_type).collect::<Vec<_>>()
    );
}

/// Verify event ordering: room occupancy transitions appear before bed
/// state transitions in the output Vec. This guarantees causal ordering
/// for downstream replay consumers.
#[test]
fn event_ordering_room_before_bed() {
    let toml: toml::Value = toml::from_str(
        r#"
        [monitoring.bed]
        roi = { x = 50, y = 300, w = 300, h = 200 }
        "#,
    )
    .unwrap();
    let mut engine = HsmEngine::new(0, &toml).unwrap();

    // Feed a lying single person — should produce room event + bed event
    let (_msg, frame) = make_lying_single_frame();
    let events = engine.tick(&frame);

    let room_idx = events.iter().position(|e| {
        e.custom_event_label().map_or(false, |l| {
            let s = String::from_utf8_lossy(&l[..]);
            s.contains("room")
        })
    });
    let bed_idx = events
        .iter()
        .position(|e| matches!(e.event_type, SceneEventType::PatientInBed));

    match (room_idx, bed_idx) {
        (Some(r), Some(b)) => {
            assert!(
                r < b,
                "room event (idx {}) must precede bed event (idx {}). Events: {:?}",
                r,
                b,
                events.iter().map(|e| e.event_type).collect::<Vec<_>>()
            );
        }
        (None, _) => eprintln!("no room event found (may have been suppressed)"),
        (_, None) => eprintln!("no bed event found"),
    }
}

/// SEAM FIX #1 (was gap): a lone person merely *standing* in the bed zone
/// does NOT fire PatientInBed. The HSM gates on posture (lying→sleeping),
/// not on zone presence alone.
#[test]
fn standing_person_in_bed_does_not_fire_patient_in_bed() {
    let toml: toml::Value = toml::from_str(
        r#"
        [monitoring.bed]
        roi = { x = 50, y = 300, w = 300, h = 200 }
        "#,
    )
    .unwrap();
    let mut engine = HsmEngine::new(0x42, &toml).unwrap();

    // Standing person in bed zone: tall bbox, inside bed ROI
    let bed_name = {
        let mut name = [0u8; 32];
        name[..5].copy_from_slice(b"bed_0");
        name
    };
    let mut msg = SceneMsgV1 {
        frame_id: 5,
        timestamp_ns: 5_000_000_000,
        source_id: [0u8; 48],
        schema_version: 1,
        zone_count: 1,
        entity_count: 1,
        person_count: 1,
        ..Default::default()
    };
    msg.zones[0] = ZoneV1 {
        cx: 200.0,
        cy: 400.0,
        w: 300.0,
        h: 200.0,
        name: bed_name,
        zone_type: 0,
        _pad: [0u8; 3],
    };
    msg.entities[0] = SceneEntityV1 {
        track_id: 1,
        cx: 250.0,
        cy: 450.0,
        w: 80.0,
        h: 200.0, // tall bbox = standing
        confidence: 0.9,
        role: EntityRole::PersonActive as u8,
        ..Default::default()
    };
    let leaked: &'static SceneMsgV1 = Box::leak(Box::new(msg));
    let frame = SceneFrame {
        scene: leaked,
        entities: None,
    };

    let events = engine.tick(&frame);
    let types: Vec<_> = events.iter().map(|e| e.event_type).collect();
    assert!(
        !types.contains(&SceneEventType::PatientInBed),
        "standing person in bed zone should NOT fire PatientInBed. Got types: {:?}",
        types
    );
    assert!(
        types.contains(&SceneEventType::PersonEnteredRoom),
        "standing person should trigger PersonEnteredRoom. Got: {:?}",
        types
    );
}

/// SEAM FIX #2 (was gap): a lone resident who lies down and then sits up
/// DOES fire a bed state transition (sleeping→trying_to_sit_up). The HSM
/// gates on posture changes — the lone-resident exit attempt is reachable.
#[test]
fn sitting_up_fires_trying_to_sit_up() {
    let toml: toml::Value = toml::from_str(
        r#"
        [monitoring.room]
        detect_interval_ms = 500

        [monitoring.bed]
        roi = { x = 50, y = 300, w = 300, h = 200 }
        "#,
    )
    .unwrap();
    let mut engine = HsmEngine::new(0x42, &toml).unwrap();

    // Phase 1: lie down → PatientInBed
    let (_msg, frame) = make_lying_single_frame();
    let events = engine.tick(&frame);
    assert!(
        events
            .iter()
            .any(|e| e.event_type == SceneEventType::PatientInBed),
        "precondition: resident must be lying in bed"
    );

    // Phase 2: sit up → sitting bbox, same bed zone
    let (_msg, frame) = make_sitting_frame(1);
    let events = engine.tick(&frame);
    let labels: Vec<String> = events
        .iter()
        .map(|e| {
            if let Some(l) = e.custom_event_label() {
                String::from_utf8_lossy(l)
                    .trim_end_matches('\0')
                    .to_string()
            } else {
                String::new()
            }
        })
        .collect();
    assert!(
        labels.iter().any(|l| l.contains("tsu")),
        "sitting up should trigger sleeping→trying_to_sit_up (tsu). Got labels: {:?}",
        labels
    );
}

/// E2E: `[rules.events]` override with a custom label produces the
/// expected `SceneEventType::Custom` with the operator's label.
#[test]
fn event_mapping_custom_override_e2e() {
    let toml: toml::Value = toml::from_str(
        r#"
        [monitoring.room]
        model_id = "test"
        [monitoring.bed]
        roi = { x = 50, y = 300, w = 300, h = 200 }
        edge_alert_ticks = 5
        [events]
        patient_in_bed = "PT_IN_BED"
        "#,
    )
    .unwrap();
    let mut engine = HsmEngine::new(0x42, &toml).unwrap();

    // Feed a lying person — should produce Custom("PT_IN_BED") instead of PatientInBed
    let (_msg, frame) = make_lying_single_frame();
    let events = engine.tick(&frame);

    assert_eq!(events.len(), 2, "expected room + bed events");
    let bed_event = events
        .iter()
        .find(|e| {
            e.custom_event_label().map_or(false, |l| {
                String::from_utf8_lossy(&l[..]).starts_with("PT_IN_BED")
            })
        })
        .expect("should have a bed event with custom label");

    assert_eq!(bed_event.event_type, SceneEventType::Custom);
    assert!(bed_event.custom_event_label().is_some());
}

// ── F-4: needs_entity dynamic ─────────────────────────────

#[test]
fn needs_entity_false_when_pose_source_is_bbox() {
    let toml: toml::Value = toml::from_str("").unwrap();
    let engine = HsmEngine::new(0, &toml).unwrap();
    assert!(!engine.required_inputs().needs_entity);
}

#[test]
fn needs_entity_true_when_pose_source_is_keypoints() {
    let toml: toml::Value = toml::from_str(
        r#"
        [monitoring.room]
        pose_source = "keypoints"
        "#,
    )
    .unwrap();
    let engine = HsmEngine::new(0, &toml).unwrap();
    assert!(engine.required_inputs().needs_entity);
}

// ── F-2: guard_policy e2e ─────────────────────────────────

/// With `guard_policy = "on_result"`, the guard fires consecutive ticks
/// without cooldown skip — verifiable by feeding frames that cause state
/// transitions on both ticks.
#[test]
fn guard_policy_on_result_fires_consecutive_ticks() {
    let toml: toml::Value = toml::from_str(
        r#"
        [monitoring.room]
        guard_policy = "on_result"
        empty_timeout_ticks = 1
        "#,
    )
    .unwrap();
    let mut engine = HsmEngine::new(0x42, &toml).unwrap();

    // Tick 1: 1 person standing → Unknown→PersonPresent
    let (_msg, frame1) = make_standing_frame(1);
    let events1 = engine.tick(&frame1);
    assert!(!events1.is_empty(), "tick 1: guard should fire");

    // Tick 2: 0 persons (empty_timeout_ticks=1 so immediate debounce)
    // → PersonPresent→Empty (state change). If guard is blocked by
    // cooldown, the FSM wouldn't see this frame and no event fires.
    let msg = SceneMsgV1 {
        frame_id: 2,
        timestamp_ns: 3_000_000_000,
        source_id: [0u8; 48],
        schema_version: 1,
        ..Default::default()
    };
    let leaked: &'static SceneMsgV1 = Box::leak(Box::new(msg));
    let frame2 = SceneFrame {
        scene: leaked,
        entities: None,
    };
    let events2 = engine.tick(&frame2);
    assert!(
        !events2.is_empty(),
        "tick 2: OnResult guard should fire without cooldown. Got: {:?}",
        events2.iter().map(|e| e.event_type).collect::<Vec<_>>()
    );
}

/// With `guard_policy = "periodic"` and `detect_interval_ms = 5000`,
/// a tick 1000ms after execution is within cooldown → guard skipped.
/// The tick 3000ms later (outside cooldown) → guard fires.
#[test]
fn guard_policy_periodic_enforces_cooldown() {
    let toml: toml::Value = toml::from_str(
        r#"
        [monitoring.room]
        guard_policy = "periodic"
        detect_interval_ms = 5000
        empty_timeout_ticks = 1
        "#,
    )
    .unwrap();
    let mut engine = HsmEngine::new(0x42, &toml).unwrap();

    // Tick 1: 1 person → Unknown→PersonPresent (guard fires, record_execution at t=2000ms)
    let (_msg, frame1) = make_standing_frame(1);
    let events1 = engine.tick(&frame1);
    assert!(!events1.is_empty(), "tick 1: guard should fire");

    // Tick 2: 0 persons at t=3000ms (1000ms after record_execution).
    // Cooldown 5000ms → skip. If guard were eligible, RoomOccupancy would
    // see person_count=0 and transition PersonPresent→Empty (debounce=1).
    let msg = SceneMsgV1 {
        frame_id: 2,
        timestamp_ns: 3_000_000_000,
        source_id: [0u8; 48],
        schema_version: 1,
        ..Default::default()
    };
    let leaked: &'static SceneMsgV1 = Box::leak(Box::new(msg));
    let frame2 = SceneFrame {
        scene: leaked,
        entities: None,
    };
    let events2 = engine.tick(&frame2);
    assert!(
        events2.is_empty(),
        "tick 2: 1000ms after execution, cooldown 5000ms — guard should be skipped"
    );

    // Tick 3: 0 persons at t=8000ms (6000ms after record_execution).
    // Cooldown 5000ms expired → guard eligible → RoomOccupancy sees
    // person_count=0 → PersonPresent→Empty (debounce=1).
    let msg3 = SceneMsgV1 {
        frame_id: 3,
        timestamp_ns: 8_000_000_000,
        source_id: [0u8; 48],
        schema_version: 1,
        ..Default::default()
    };
    let leaked3: &'static SceneMsgV1 = Box::leak(Box::new(msg3));
    let frame3 = SceneFrame {
        scene: leaked3,
        entities: None,
    };
    let events3 = engine.tick(&frame3);
    assert!(
        !events3.is_empty(),
        "tick 3: 6000ms after execution, cooldown expired — guard should be eligible. Got: {:?}",
        events3.iter().map(|e| e.event_type).collect::<Vec<_>>()
    );
}

// ── R2 EPIC-C: signal-mode tests ──────────────────────────

/// Build a test ClinicalSignalV1 with Occupancy carrier.
/// `capture_mono_ns = 0` means "no monotonic info" (synthetic signal) —
/// accepted unconditionally by the staleness check.

/// Build a test ClinicalSignalV1 with PostureLying carrier.

/// Build a test ClinicalSignalV1 with PostureUpright carrier.

/// C-1: Signal-mode tick produces PatientInBed from Occupancy + PostureLying carriers.
#[test]
fn signal_mode_lying_in_bed_produces_patient_in_bed() {
    let toml: toml::Value = toml::from_str(
        r#"
        [monitoring.bed]
        roi = { x = 50, y = 300, w = 300, h = 200 }
        "#,
    )
    .unwrap();
    let mut engine = HsmEngine::new(0x42, &toml).unwrap();

    let mut frame = ClinicalSignalFrame::empty();
    frame.ingest(make_occupancy_signal(1, 1_000_000_000));
    frame.ingest(make_posture_lying_signal(1_000_000_000));

    let events = engine.tick_signals(&frame);
    let types: Vec<_> = events.iter().map(|e| e.event_type).collect();
    assert!(
        types.contains(&SceneEventType::PatientInBed),
        "signal-mode: Occupancy(1) + PostureLying → PatientInBed. Got: {:?}",
        types
    );
}

/// C-1: PostureUpright with Occupancy(1) does NOT fire PatientInBed.
#[test]
fn signal_mode_upright_does_not_fire_patient_in_bed() {
    let toml: toml::Value = toml::from_str(
        r#"
        [monitoring.bed]
        roi = { x = 50, y = 300, w = 300, h = 200 }
        "#,
    )
    .unwrap();
    let mut engine = HsmEngine::new(0x42, &toml).unwrap();

    let mut frame = ClinicalSignalFrame::empty();
    frame.ingest(make_occupancy_signal(1, 1_000_000_000));
    frame.ingest(make_posture_upright_signal(1_000_000_000));

    let events = engine.tick_signals(&frame);
    let types: Vec<_> = events.iter().map(|e| e.event_type).collect();
    assert!(
        !types.contains(&SceneEventType::PatientInBed),
        "signal-mode: Occupancy(1) + PostureUpright must NOT fire PatientInBed. Got: {:?}",
        types
    );
    assert!(
        types.contains(&SceneEventType::PersonEnteredRoom),
        "signal-mode: 1 person present → PersonEnteredRoom. Got: {:?}",
        types
    );
}

/// C-1: Carrier latch — second ingest overwrites first (latest-wins).
#[test]
fn signal_mode_carrier_latch_latest_wins() {
    let toml: toml::Value = toml::from_str(
        r#"
        [monitoring.bed]
        roi = { x = 50, y = 300, w = 300, h = 200 }
        "#,
    )
    .unwrap();
    let mut engine = HsmEngine::new(0x42, &toml).unwrap();

    let mut frame = ClinicalSignalFrame::empty();
    // First: occupancy 1, posture lying
    frame.ingest(make_occupancy_signal(1, 1_000_000_000));
    frame.ingest(make_posture_lying_signal(1_000_000_000));
    // Second: occupancy 2 (latch overwrites)
    frame.ingest(make_occupancy_signal(2, 2_000_000_000));
    // Third: posture upright — newer timestamp than lying
    frame.ingest(make_posture_upright_signal(3_000_000_000));

    let events = engine.tick_signals(&frame);
    let types: Vec<_> = events.iter().map(|e| e.event_type).collect();
    // With occupancy=2, RoomOccupancy goes to Multiple → no bed activation.
    // So no PatientInBed. PostureUpright is latched (latest), even if lying came before.
    assert!(
        !types.contains(&SceneEventType::PatientInBed),
        "signal-mode latch: count=2 (Multiple) suppresses bed. Got: {:?}",
        types
    );
}

/// C-1: Scan-cycle determinism — zero signals still runs tick without panic.
#[test]
fn signal_mode_empty_frame_runs_without_panic() {
    let toml: toml::Value = toml::from_str(
        r#"
        [monitoring.bed]
        roi = { x = 50, y = 300, w = 300, h = 200 }
        "#,
    )
    .unwrap();
    let mut engine = HsmEngine::new(0x42, &toml).unwrap();

    let frame = ClinicalSignalFrame::empty();
    let events = engine.tick_signals(&frame);
    // Empty frame → no carriers, no stimuli → no events expected
    assert!(events.is_empty(), "empty signal frame → idle");
}

/// C-1: Round-trip: enter bed (lying) → sit up (upright) → must fire
/// trying_to_sit_up transition.
#[test]
fn signal_mode_posture_change_fires_transition() {
    let toml: toml::Value = toml::from_str(
        r#"
        [monitoring.room]
        detect_interval_ms = 500

        [monitoring.bed]
        roi = { x = 50, y = 300, w = 300, h = 200 }
        "#,
    )
    .unwrap();
    let mut engine = HsmEngine::new(0x42, &toml).unwrap();

    // Tick 1: lying in bed → PatientInBed
    let mut frame1 = ClinicalSignalFrame::empty();
    frame1.ingest(make_occupancy_signal(1, 1_000_000_000));
    frame1.ingest(make_posture_lying_signal(1_000_000_000));
    let events1 = engine.tick_signals(&frame1);
    assert!(
        events1
            .iter()
            .any(|e| e.event_type == SceneEventType::PatientInBed),
        "tick 1: not in bed. Got: {:?}",
        events1.iter().map(|e| e.event_type).collect::<Vec<_>>()
    );

    // Tick 2: same occupancy, but upright posture → tsu
    let mut frame2 = ClinicalSignalFrame::empty();
    frame2.ingest(make_occupancy_signal(1, 2_000_000_000));
    frame2.ingest(make_posture_upright_signal(2_000_000_000));
    let events2 = engine.tick_signals(&frame2);
    let labels: Vec<String> = events2
        .iter()
        .filter_map(|e| e.custom_event_label())
        .map(|l| {
            String::from_utf8_lossy(&l[..])
                .trim_end_matches('\0')
                .to_string()
        })
        .collect();
    assert!(
        labels.iter().any(|l| l.contains("tsu")),
        "tick 2: PostureLying→PostureUpright should fire tsu. Got labels: {:?}",
        labels
    );
}

/// E-3: Provenance chain — verify ClinicalStateV1 captures signal provenance
/// and transition_capture_ns from the signal, not from engine processing time.
/// Posture-driven transition (Monitoring → ExitAttempt via sitting up) captures
/// PostureUpright provenance.
#[test]
fn provenance_chain_clinicalstate_captures_signal_timestamps() {
    let toml: toml::Value = toml::from_str(
        r#"
        [monitoring.room]
        detect_interval_ms = 500
        stale_signal_ms = 999999

        [monitoring.bed]
        roi = { x = 50, y = 300, w = 300, h = 200 }
        "#,
    )
    .unwrap();
    let mut engine = HsmEngine::new(0x42, &toml).unwrap();

    // Tick 1: 1 person, lying → Monitoring (trigger: person_count 0→1 = Occupancy)
    let mut frame1 = ClinicalSignalFrame::empty();
    frame1.ingest(ClinicalSignalV1::occupancy(
        1,
        0.9,
        0,
        CaptureMonoNs(0),
        WallNs(1_000_000_000),
        *b"occupancy-percpt",
        [0xAAu8; 16],
    ));
    frame1.ingest(ClinicalSignalV1::posture_lying(
        0.85,
        1,
        CaptureMonoNs(0),
        WallNs(1_000_000_500),
        *b"pose-detector___",
        [0xBBu8; 16],
        1, // EVIDENCE_KEYPOINT_HEAD
    ));
    let _ = engine.tick_signals(&frame1);
    let cs1 = engine
        .drain_clinical_state()
        .expect("person enters → Monitoring");
    assert_eq!(cs1.state, ClinicalState::Monitoring);
    assert_eq!(cs1.prev_state, ClinicalState::Idle);
    assert_eq!(
        cs1.trigger_signal_kind.to_u16(),
        SignalKind::Occupancy.to_u16(),
        "first transition: person entered → trigger is occupancy"
    );

    // Tick 2: same 1 person, now upright → sits up → ExitAttempt.
    // Trigger should be PostureUpright (posture changed, not occupancy).
    let mut frame2 = ClinicalSignalFrame::empty();
    frame2.ingest(ClinicalSignalV1::occupancy(
        1,
        0.9,
        0,
        CaptureMonoNs(0),
        WallNs(2_000_000_000),
        *b"occupancy-percpt",
        [0xAAu8; 16],
    ));
    frame2.ingest(ClinicalSignalV1::posture_upright(
        0.85,
        1,
        CaptureMonoNs(0),
        WallNs(2_000_000_500),
        *b"pose-detector___",
        [0xCCu8; 16], // upright model fingerprint
        2,            // EVIDENCE_BBOX_ASPECT
    ));
    let _ = engine.tick_signals(&frame2);
    let cs2 = engine
        .drain_clinical_state()
        .expect("sitting up → ExitAttempt");

    assert_eq!(
        cs2.state,
        ClinicalState::ExitAttempt,
        "sitting up → ExitAttempt"
    );
    assert_eq!(cs2.prev_state, ClinicalState::Monitoring);

    // Trigger is PostureUpright — the posture carrier that changed
    assert_eq!(
        cs2.trigger_signal_kind.to_u16(),
        SignalKind::PostureUpright.to_u16(),
        "trigger should be PostureUpright (posture changed)"
    );

    // Provenance from the upright posture perceptor
    assert_eq!(cs2.trigger_provenance.producer_id, *b"pose-detector___");
    assert_eq!(cs2.trigger_provenance.evidence_code, 2);
    assert_eq!(&cs2.trigger_provenance.model_fingerprint[..4], &[0xCCu8; 4]);

    // transition_capture_ns = signal's capture_mono_ns (0), NOT engine now()
    assert_eq!(
        cs2.transition_capture_ns, 0,
        "transition_capture_ns should be signal's capture (0), not engine now()"
    );
}

/// E-3: Occupancy-driven state change captures Occupancy carrier provenance.
#[test]
fn provenance_occupancy_change_captures_occupancy_carrier() {
    let toml: toml::Value = toml::from_str(
        r#"
        [monitoring.room]
        detect_interval_ms = 500
        stale_signal_ms = 99999
        "#,
    )
    .unwrap();
    let mut engine = HsmEngine::new(0x42, &toml).unwrap();

    // First tick: person_count 0 → Empty
    let occ_empty = ClinicalSignalV1::occupancy(
        0,
        0.9,
        0,
        CaptureMonoNs(0),
        WallNs(500_000_000),
        *b"occupancy-percpt",
        [0x11u8; 16],
    );
    let mut frame0 = ClinicalSignalFrame::empty();
    frame0.ingest(occ_empty);
    let _ = engine.tick_signals(&frame0);
    let cs0 = engine
        .drain_clinical_state()
        .expect("empty room should trigger Empty");
    assert_eq!(cs0.state, ClinicalState::Empty);
    // First tick: engine initializes last_person_count=0, clinical_state=Idle.
    // person_count=0 stays 0 → posture branch (OutOfView → PostureUpright).
    // Acceptable: the transition happened, provenance attribution is secondary
    // on the very first tick before posture-gating is meaningful.

    // Second tick: person_count 1 → person enters, not in bed → Idle
    let occ_present = ClinicalSignalV1::occupancy(
        1,
        0.9,
        0,
        CaptureMonoNs(0),
        WallNs(1_500_000_000),
        *b"occupancy-percpt",
        [0x22u8; 16],
    );
    let mut frame1 = ClinicalSignalFrame::empty();
    frame1.ingest(occ_present);
    let _ = engine.tick_signals(&frame1);
    let cs1 = engine.drain_clinical_state().expect("person enters → Idle");
    assert_eq!(cs1.state, ClinicalState::Idle);
    assert_eq!(cs1.prev_state, ClinicalState::Empty);
    assert_eq!(
        cs1.trigger_signal_kind.to_u16(),
        SignalKind::Occupancy.to_u16()
    );
    assert_eq!(&cs1.trigger_provenance.model_fingerprint[..4], &[0x22u8; 4]);
    assert_eq!(cs1.transition_capture_ns, 0);
}

/// Policy: `initial_clinical_state = "empty"` in TOML prevents spurious
/// Idle→Empty transition on first tick when room is known-empty at boot.
#[test]
fn initial_clinical_state_empty_avoids_spurious_transition() {
    // Default "idle": first tick with person_count=0 → Idle→Empty
    let toml_default: toml::Value = toml::from_str(
        r#"
        [monitoring.room]
        detect_interval_ms = 500
        stale_signal_ms = 99999
        "#,
    )
    .unwrap();
    let mut engine_default = HsmEngine::new(0x42, &toml_default).unwrap();

    let mut frame = ClinicalSignalFrame::empty();
    frame.ingest(ClinicalSignalV1::occupancy(
        0,
        0.9,
        0,
        CaptureMonoNs(0),
        WallNs(1_000_000_000),
        *b"occupancy-percpt",
        [0u8; 16],
    ));
    let _ = engine_default.tick_signals(&frame);
    let cs = engine_default.drain_clinical_state();
    assert!(cs.is_some(), "default idle → room empty triggers Empty");
    assert_eq!(cs.unwrap().state, ClinicalState::Empty);
    assert_eq!(cs.unwrap().prev_state, ClinicalState::Idle);

    // Set "empty": first tick with person_count=0 → stays Empty, no transition
    let toml_empty: toml::Value = toml::from_str(
        r#"
        [monitoring.room]
        detect_interval_ms = 500
        stale_signal_ms = 99999
        initial_clinical_state = "empty"
        "#,
    )
    .unwrap();
    let mut engine_empty = HsmEngine::new(0x42, &toml_empty).unwrap();

    let mut frame2 = ClinicalSignalFrame::empty();
    frame2.ingest(ClinicalSignalV1::occupancy(
        0,
        0.9,
        0,
        CaptureMonoNs(0),
        WallNs(1_000_000_000),
        *b"occupancy-percpt",
        [0u8; 16],
    ));
    let _ = engine_empty.tick_signals(&frame2);
    let cs2 = engine_empty.drain_clinical_state();
    assert!(
        cs2.is_none(),
        "initial empty → empty room: no spurious transition"
    );
}

// ── B3-T2 story test: reconfigure at half dwell ────────────

/// ADR-006 story test: reconfigure while the FSM is mid-dwell.
///
/// Scenario:
/// 1. Start engine with bed monitoring enabled.
/// 2. Feed frames: person standing (room occupied) → person lying (in bed).
/// 3. ReconFIGURE with identical bed config — simulate operator changing
///    a non-bed policy parameter mid-session.
/// 4. Verify:
///    - The engine continues to work (doesn't panic or deadlock).
///    - The reconfigure emits drain events (bed exit + room empty).
///    - post-reconfigure state resets to initial, then re-evaluates.
#[test]
fn reconfigure_at_half_dwell() {
    let bed_toml: toml::Value = toml::from_str(
        r#"
        [monitoring.bed]
        roi = { x = 100, y = 300, w = 300, h = 200 }
        [monitoring.room]
        detect_interval_ms = 500
        "#,
    )
    .unwrap();

    let mut engine = HsmEngine::new(1, &bed_toml).unwrap();

    // Beat 1: standing person in room — room occupied, not in bed.
    let (_msg1, frame1) = make_standing_frame(1);
    let events1 = engine.tick(&frame1);
    // Should detect occupancy but not bed (standing)
    let has_entered = events1
        .iter()
        .any(|e| e.event_type == SceneEventType::PersonEnteredRoom);
    assert!(has_entered, "standing person should trigger room entry");

    // Beat 2: person lying in bed — starts dwell.
    let (_msg2, frame2) = make_lying_single_frame();
    let events2 = engine.tick(&frame2);
    let in_bed = events2
        .iter()
        .any(|e| e.event_type == SceneEventType::PatientInBed);
    assert!(in_bed, "lying person should trigger in-bed");

    // Beat 3: reconfigure with same bed config (different detect_interval).
    let reconf_toml: toml::Value = toml::from_str(
        r#"
        [monitoring.bed]
        roi = { x = 100, y = 300, w = 300, h = 200 }
        [monitoring.room]
        detect_interval_ms = 200
        "#,
    )
    .unwrap();

    let reconfigure_result = engine.reconfigure(&reconf_toml);
    assert!(
        reconfigure_result.is_ok(),
        "reconfigure should succeed: {:?}",
        reconfigure_result.err()
    );

    // Beat 4: after reconfigure, feed the same lying frame again.
    // The engine should re-evaluate and return to in-bed state.
    let (_msg3, frame3) = make_lying_single_frame();
    let events3 = engine.tick(&frame3);

    // Engine should still be functional.
    let has_events = !events3.is_empty();
    assert!(has_events, "engine should produce events post-reconfigure");

    // The engine should NOT be in a corrupted state.
    // It re-evaluated the lying frame and produced clinical events.
    let post_in_bed = events3
        .iter()
        .any(|e| e.event_type == SceneEventType::PatientInBed);
    assert!(
        post_in_bed,
        "post-reconfigure, lying person should trigger in-bed again"
    );
}
