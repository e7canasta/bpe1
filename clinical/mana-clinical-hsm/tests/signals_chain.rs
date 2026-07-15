//! Full R2 signal-chain integration test.
//! =======================================
//! The `signal_mode_*` tests in `integration.rs` hand-build `ClinicalSignalV1`
//! values. This test instead drives the **real perceptor distillation** — the
//! pose-detector's actual `classify_pose` → `build_posture_wire` — into the
//! engine's signal-mode, proving the chain end-to-end:
//!
//!   real bbox geometry → classify_pose → ClinicalSignalV1 (wire) → ingest →
//!   HsmEngine::tick_signals → SceneEventV1
//!
//! This is the piece R2 lacked: an in-process proof that the signal architecture
//! produces correct clinical decisions through the *real* perceptor logic, not a
//! per-crate bench mock. It does not need iceoryx2 (that is `mana-launch`'s job);
//! it closes the "does the chain work?" gap deterministically.

use mana_clinical_engine::{ClinicalEngine, ClinicalSignalFrame};
use mana_clinical_hsm::HsmEngine;
use mana_clinical_states::{BBox, PostureThresholds};
use mana_perceptor_pose::config::PoseSource;
use mana_perceptor_pose::posture::{build_posture_wire, classify_pose};
use mana_types::clinical_signal::{CaptureMonoNs, ClinicalSignalV1, SignalKind, WallNs};
use mana_types::event::SceneEventType;
use mana_types::now_mono_boot_ns;

const POSE_PRODUCER: [u8; 16] = *b"pose-perceptor__";
const OCC_PRODUCER: [u8; 16] = *b"occupancy-percpt";

fn engine_with_bed() -> HsmEngine {
    let toml: toml::Value = toml::from_str(
        r#"
        [monitoring.bed]
        roi = { x = 50, y = 300, w = 300, h = 200 }
        "#,
    )
    .unwrap();
    HsmEngine::new(0x42, &toml).unwrap()
}

/// The occupancy signal exactly as `mana-perceptor-occupancy` emits it.
fn occupancy_signal(count: u32) -> ClinicalSignalV1 {
    ClinicalSignalV1::occupancy(
        count,
        0.95,
        0,
        CaptureMonoNs(now_mono_boot_ns()),
        WallNs(1_000_000_000),
        OCC_PRODUCER,
        [0u8; 16],
    )
}

/// The BedExit stimulus exactly as `mana-perceptor-exit` emits it (posture-lying
/// absent beyond its timeout).
fn bed_exit_stimulus() -> ClinicalSignalV1 {
    use mana_types::clinical_signal::{
        BedExitData, Provenance, SignalNature, SignalPayload, TRACK_ID_AGGREGATE,
    };
    ClinicalSignalV1 {
        schema_version: ClinicalSignalV1::CURRENT_SCHEMA_VERSION,
        kind: SignalKind::BedExit,
        nature: SignalNature::Stimulus,
        _pad: 0,
        _pad_align: [0u8; 4],
        confidence: 1.0,
        track_id: TRACK_ID_AGGREGATE,
        capture_mono_ns: CaptureMonoNs(now_mono_boot_ns()),
        wall_ns: WallNs(1_000_000_000),
        provenance: Provenance {
            producer_id: *b"exit-perceptor__",
            model_fingerprint: [0u8; 16],
            evidence_code: 0,
            _pad: 0,
        },
        payload: SignalPayload {
            bed_exit: BedExitData { _pad: [0u8; 32] },
        },
    }
}

// ── Time-controlled helpers (mono=0 sentinel → clock uses wall + skips staleness).
// Let a test advance the clock past the FSM guard cooldown (~detect_interval_ms).
fn occ_at(count: u32, wall_s: i64) -> ClinicalSignalV1 {
    ClinicalSignalV1::occupancy(
        count,
        0.95,
        0,
        CaptureMonoNs(0),
        WallNs(wall_s * 1_000_000_000),
        OCC_PRODUCER,
        [0u8; 16],
    )
}
fn lying_at(wall_s: i64) -> ClinicalSignalV1 {
    ClinicalSignalV1::posture_lying(
        0.9,
        0,
        CaptureMonoNs(0),
        WallNs(wall_s * 1_000_000_000),
        POSE_PRODUCER,
        [0u8; 16],
        0,
    )
}
fn bed_exit_at(wall_s: i64) -> ClinicalSignalV1 {
    let mut s = bed_exit_stimulus();
    s.capture_mono_ns = CaptureMonoNs(0);
    s.wall_ns = WallNs(wall_s * 1_000_000_000);
    s
}

/// A wide bbox (w > h·1.2) — a lying person seen from the foot of the bed.
fn lying_bbox() -> BBox {
    BBox {
        x: 60,
        y: 320,
        w: 260,
        h: 90,
        conf: 0.9,
    }
}

/// A tall bbox (h > w·1.5) — an upright/sitting person.
fn upright_bbox() -> BBox {
    BBox {
        x: 150,
        y: 300,
        w: 70,
        h: 240,
        conf: 0.9,
    }
}

/// FULL CHAIN: a real lying bbox, distilled by the real pose-detector into a real
/// PostureLying signal, drives the engine to PatientInBed.
#[test]
fn real_pose_distillation_lying_fires_patient_in_bed() {
    let mut engine = engine_with_bed();

    // ── Real distillation, exactly as mana-perceptor-pose does it ──
    let posture = classify_pose(
        PoseSource::Bbox,
        lying_bbox(),
        Vec::new(),
        &PostureThresholds::default(),
    );
    assert_eq!(
        posture,
        mana_clinical_states::Posture::Lying,
        "the real classifier must call the wide bbox 'Lying'"
    );
    let posture_sig = build_posture_wire(posture, 0.9, PoseSource::Bbox, POSE_PRODUCER);
    assert_eq!(
        posture_sig.kind,
        SignalKind::PostureLying,
        "wire must carry PostureLying"
    );
    assert!(posture_sig.is_carrier());

    // ── Feed the real signals through the real engine ──
    let mut frame = ClinicalSignalFrame::empty();
    frame.ingest(occupancy_signal(1));
    frame.ingest(posture_sig);

    let events = engine.tick_signals(&frame);
    let types: Vec<_> = events.iter().map(|e| e.event_type).collect();
    assert!(
        types.contains(&SceneEventType::PatientInBed),
        "full chain: real lying distillation + Occupancy(1) → PatientInBed. Got: {types:?}"
    );
}

/// FULL CHAIN: a real upright bbox distilled into PostureUpright does NOT fire
/// PatientInBed — the R2 fix (posture gates a lone resident) holds through the
/// real perceptor logic, not just hand-built signals.
#[test]
fn real_pose_distillation_upright_does_not_fire_patient_in_bed() {
    let mut engine = engine_with_bed();

    let posture = classify_pose(
        PoseSource::Bbox,
        upright_bbox(),
        Vec::new(),
        &PostureThresholds::default(),
    );
    assert_ne!(
        posture,
        mana_clinical_states::Posture::Lying,
        "the real classifier must NOT call the tall bbox 'Lying'"
    );
    let posture_sig = build_posture_wire(posture, 0.9, PoseSource::Bbox, POSE_PRODUCER);
    assert_eq!(posture_sig.kind, SignalKind::PostureUpright);

    let mut frame = ClinicalSignalFrame::empty();
    frame.ingest(occupancy_signal(1));
    frame.ingest(posture_sig);

    let events = engine.tick_signals(&frame);
    let types: Vec<_> = events.iter().map(|e| e.event_type).collect();
    assert!(
        !types.contains(&SceneEventType::PatientInBed),
        "full chain: real upright distillation must NOT fire PatientInBed. Got: {types:?}"
    );
}

/// FAIL-SAFE: a patient is lying, then posture detection DROPS OUT (no posture
/// carrier) while a BedExit stimulus arrives (exit-detector's independent timeout).
/// Without the fail-safe the ctx keeps a stale `Lying` forever and never alerts;
/// with it, the FSM forces `OutOfView` → fires `PatientLeftBed`. This is the layer
/// that catches a patient who got up while occluded (the foot-of-bed dropout hole).
#[test]
fn bed_exit_stimulus_forces_exit_when_posture_lost() {
    let mut engine = engine_with_bed();

    // t=1s: patient lying in bed. (Timestamps advance the clock past the FSM
    // guard cooldown between ticks — real ticks are 500 ms apart over seconds.)
    let mut f = ClinicalSignalFrame::empty();
    f.ingest(occ_at(1, 1));
    f.ingest(lying_at(1));
    let _ = engine.tick_signals(&f);

    // t=5s: posture LOST (no carrier), occupancy present, exit-detector fired
    // BedExit ONCE. The fail-safe forces OutOfView, which persists in the ctx.
    let mut f = ClinicalSignalFrame::empty();
    f.ingest(occ_at(1, 5));
    f.ingest(bed_exit_at(5));
    let mut all: Vec<_> = engine
        .tick_signals(&f)
        .iter()
        .map(|e| e.event_type)
        .collect();

    // t=9s: still no posture, NO stimulus — the ctx holds OutOfView (persists until
    // a fresh posture arrives), so the exit fires once the guard is eligible again.
    let mut f = ClinicalSignalFrame::empty();
    f.ingest(occ_at(1, 9));
    all.extend(engine.tick_signals(&f).iter().map(|e| e.event_type));

    assert!(
        all.contains(&SceneEventType::PatientLeftBed),
        "BedExit stimulus + posture lost must force an exit alert (fail-safe). Got: {all:?}"
    );
}

/// CONTROL: the hole the fail-safe fills. Same timeline but WITHOUT the stimulus —
/// posture lost with no BedExit → the ctx keeps stale Lying → NO exit fires. This
/// pins that the stimulus (not the carriers alone) is what closes the dropout gap.
#[test]
fn posture_lost_without_stimulus_stays_monitoring() {
    let mut engine = engine_with_bed();

    let mut f = ClinicalSignalFrame::empty();
    f.ingest(occ_at(1, 1));
    f.ingest(lying_at(1));
    let _ = engine.tick_signals(&f);

    // Posture lost, NO stimulus, same time span → stale Lying retained → no exit.
    let mut all: Vec<_> = Vec::new();
    for t in [5, 9] {
        let mut f = ClinicalSignalFrame::empty();
        f.ingest(occ_at(1, t));
        all.extend(engine.tick_signals(&f).iter().map(|e| e.event_type));
    }
    let types = all;
    assert!(
        !types.contains(&SceneEventType::PatientLeftBed),
        "without the BedExit stimulus, posture-loss keeps stale Lying — no exit (the hole). Got: {types:?}"
    );
}

/// FULL CHAIN: 2+ people → idle (no PatientInBed) even with a lying posture
/// signal present — occupancy gating through the real chain.
#[test]
fn real_chain_two_people_stays_idle() {
    let mut engine = engine_with_bed();

    let posture = classify_pose(
        PoseSource::Bbox,
        lying_bbox(),
        Vec::new(),
        &PostureThresholds::default(),
    );
    let posture_sig = build_posture_wire(posture, 0.9, PoseSource::Bbox, POSE_PRODUCER);

    let mut frame = ClinicalSignalFrame::empty();
    frame.ingest(occupancy_signal(2)); // visitor present
    frame.ingest(posture_sig);

    let events = engine.tick_signals(&frame);
    let types: Vec<_> = events.iter().map(|e| e.event_type).collect();
    assert!(
        !types.contains(&SceneEventType::PatientInBed),
        "full chain: 2 people → idle, no PatientInBed despite lying posture. Got: {types:?}"
    );
}
