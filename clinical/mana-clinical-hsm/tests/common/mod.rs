//! Shared test fixtures for HSM integration tests.

use mana_clinical_engine::SceneFrame;
use mana_types::clinical_signal::{CaptureMonoNs, ClinicalSignalV1, WallNs};
use mana_types::scene_msg::{EntityRole, SceneEntityV1, SceneMsgV1, ZoneV1};

/// Build a single-person lying-in-bed frame: w=200,h=100 (wide=lying),
/// bbox center within the bed zone (cx=250,cy=450, inside 50..350,300..500).
pub fn make_lying_single_frame() -> (SceneMsgV1, SceneFrame<'static>) {
    let bed_name = {
        let mut name = [0u8; 32];
        name[..5].copy_from_slice(b"bed_0");
        name
    };
    let mut msg = SceneMsgV1 {
        frame_id: 3,
        timestamp_ns: 3_000_000_000,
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
        w: 200.0,
        h: 100.0,
        confidence: 0.9,
        role: EntityRole::PersonActive as u8,
        ..Default::default()
    };
    let leaked: &'static SceneMsgV1 = Box::leak(Box::new(msg.clone()));
    (
        msg,
        SceneFrame {
            scene: leaked,
            entities: None,
        },
    )
}

/// Build a frame with `count` standing persons (h=200,w=80 = tall).
pub fn make_standing_frame(count: u8) -> (SceneMsgV1, SceneFrame<'static>) {
    let mut msg = SceneMsgV1 {
        frame_id: 2,
        timestamp_ns: 2_000_000_000,
        source_id: [0u8; 48],
        schema_version: 1,
        zone_count: 0,
        entity_count: count as u32,
        person_count: count,
        ..Default::default()
    };
    for i in 0..count {
        msg.entities[i as usize] = SceneEntityV1 {
            track_id: (i + 1) as u64,
            cx: 250.0 + (i as f32 * 100.0),
            cy: 450.0,
            w: 80.0,
            h: 200.0,
            confidence: 0.9,
            role: EntityRole::PersonActive as u8,
            ..Default::default()
        };
    }
    let leaked: &'static SceneMsgV1 = Box::leak(Box::new(msg.clone()));
    (
        msg,
        SceneFrame {
            scene: leaked,
            entities: None,
        },
    )
}

/// Build a frame with 0 persons (empty room).
pub fn make_empty_frame() -> (SceneMsgV1, SceneFrame<'static>) {
    let msg = SceneMsgV1 {
        frame_id: 100,
        timestamp_ns: 1_000_000_000,
        source_id: [0u8; 48],
        schema_version: 1,
        ..Default::default()
    };
    let leaked: &'static SceneMsgV1 = Box::leak(Box::new(msg.clone()));
    (
        msg,
        SceneFrame {
            scene: leaked,
            entities: None,
        },
    )
}

/// Build a sitting frame (roughly square bbox: w=150,h=150).
pub fn make_sitting_frame(count: u8) -> (SceneMsgV1, SceneFrame<'static>) {
    let bed_name = {
        let mut name = [0u8; 32];
        name[..5].copy_from_slice(b"bed_0");
        name
    };
    let mut msg = SceneMsgV1 {
        frame_id: 4,
        timestamp_ns: 4_000_000_000,
        source_id: [0u8; 48],
        schema_version: 1,
        zone_count: 1,
        entity_count: count as u32,
        person_count: count,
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
    for i in 0..count {
        msg.entities[i as usize] = SceneEntityV1 {
            track_id: (i + 1) as u64,
            cx: 250.0 + (i as f32 * 100.0),
            cy: 450.0,
            w: 150.0,
            h: 150.0,
            confidence: 0.9,
            role: EntityRole::PersonActive as u8,
            ..Default::default()
        };
    }
    let leaked: &'static SceneMsgV1 = Box::leak(Box::new(msg.clone()));
    (
        msg,
        SceneFrame {
            scene: leaked,
            entities: None,
        },
    )
}

/// Build a test ClinicalSignalV1 with Occupancy carrier.
pub fn make_occupancy_signal(count: u32, ts_ns: i64) -> ClinicalSignalV1 {
    ClinicalSignalV1::occupancy(
        count,
        0.9,
        0,
        CaptureMonoNs(0),
        WallNs(ts_ns),
        *b"occupancy-percpt",
        [0u8; 16],
    )
}

/// Build a test ClinicalSignalV1 with PostureLying carrier.
pub fn make_posture_lying_signal(ts_ns: i64) -> ClinicalSignalV1 {
    ClinicalSignalV1::posture_lying(
        0.85,
        1,
        CaptureMonoNs(0),
        WallNs(ts_ns),
        *b"pose-detector___",
        [0u8; 16],
        0,
    )
}

/// Build a test ClinicalSignalV1 with PostureUpright carrier.
pub fn make_posture_upright_signal(ts_ns: i64) -> ClinicalSignalV1 {
    ClinicalSignalV1::posture_upright(
        0.85,
        1,
        CaptureMonoNs(0),
        WallNs(ts_ns),
        *b"pose-detector___",
        [0u8; 16],
        0,
    )
}
