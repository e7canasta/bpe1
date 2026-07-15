//! mana-track/src/tracker/body/tests.rs — Body estimator unit + integration tests

use crate::kalman::BboxKalman;
use mana_geometry::primitives::Point;
use mana_types::entity::{KeypointWireV1, MAX_KEYPOINTS};
use mana_types::staging::body::PartId;
use mana_types::staging::body::Provenance;

use super::super::Track;
use super::bed_zone::BedZone;
use super::bundle::BodyEstimators;
use super::calibration::{CalibrationDriftConfig, CalibrationDriftDetector};
use super::head::{
    HeadConfig, HeadEstimator, KP_LEFT_EYE, KP_LEFT_SHOULDER, KP_NOSE, KP_RIGHT_EYE,
    KP_RIGHT_SHOULDER,
};
use super::limb::{LimbConfig, LimbEstimator, LimbId, LimbKalmanParams, Tier3Strategy};
use super::torso::{TorsoConfig, TorsoEstimator};

/// Sentinel torso for limb tests that don't consume the torso yet.
fn sentinel_torso() -> mana_types::staging::body::BodyPartV1 {
    mana_types::staging::body::BodyPartV1::default()
}

/// Valid torso BBox for limb tests that exercise the torso-anchor code path.
fn valid_torso_bbox(cx: f32, cy: f32, w: f32, h: f32) -> mana_types::staging::body::BodyPartV1 {
    mana_types::staging::body::BodyPartV1::with_bbox(
        PartId::Torso,
        cx,
        cy,
        w,
        h,
        Provenance::Measured,
        0.8,
        0,
    )
}

fn bed_zone() -> BedZone {
    BedZone::from_vertices(&[
        Point::new(0.1, 0.1),
        Point::new(0.9, 0.1),
        Point::new(0.85, 0.9),
        Point::new(0.15, 0.9),
    ])
    .unwrap()
}

fn head_estimator() -> HeadEstimator {
    HeadEstimator::new(
        &bed_zone(),
        HeadConfig {
            min_face_conf: 0.3,
            min_shoulder_conf: 0.3,
            head_shoulder_ratio: 0.12,
            max_interpolation_ms: 2000,
            kalman_pos_noise: 5e-4,
            kalman_vel_noise: 1e-3,
            kalman_meas_noise: 5e-3,
            kalman_vel_decay: 1.0,
            kalman_init_uncert: 1.0,
            max_dt_secs: 2.0,
            conf_decay_per_sec: 0.5,
            inferred_base_confidence: 0.35,
            mask_extreme_offset: 0.05,
        },
    )
}

fn make_track(with_mask: bool, _frame_w: u32, _frame_h: u32) -> Track<BboxKalman> {
    let mut t = Track::<BboxKalman>::default_for_test();
    if with_mask {
        t.test_set_mask_info(100, 200, 80, 100);
    }
    t
}

fn with_keypoints(track: &mut Track<BboxKalman>, kps: &[(usize, f32, f32, f32)]) {
    let mut arr = [KeypointWireV1::default(); MAX_KEYPOINTS];
    for &(i, x, y, c) in kps {
        if i < MAX_KEYPOINTS {
            arr[i] = KeypointWireV1 {
                x,
                y,
                confidence: c,
            };
        }
    }
    track.test_set_keypoints(arr);
}

fn limb_kp() -> LimbKalmanParams {
    LimbKalmanParams {
        pos_noise: 5e-4,
        vel_noise: 1e-3,
        meas_noise: 5e-3,
        vel_decay: 1.0,
        init_uncert: 1.0,
        max_dt_secs: 2.0,
        conf_decay_per_sec: 0.5,
        max_interpolation_ms: 2000,
    }
}

fn hand_l_estimator(strategy: Tier3Strategy) -> LimbEstimator {
    LimbEstimator::new(
        &bed_zone(),
        LimbConfig {
            limb_id: LimbId::HandL,
            distal_kp_idx: 9,
            proximal_kp_idx: 7,
            anchor_kp_idx: 5,
            min_distal_conf: 0.3,
            min_proximal_conf: 0.3,
            distal_ratio: 0.15,
            toward_headboard: true,
            tier3_strategy: strategy,
            kalman: limb_kp(),
            inferred_base_confidence: 0.15,
            mask_extreme_offset: 0.05,
        },
    )
}

fn foot_l_estimator(strategy: Tier3Strategy) -> LimbEstimator {
    LimbEstimator::new(
        &bed_zone(),
        LimbConfig {
            limb_id: LimbId::FootL,
            distal_kp_idx: 15,
            proximal_kp_idx: 13,
            anchor_kp_idx: 11,
            min_distal_conf: 0.3,
            min_proximal_conf: 0.3,
            distal_ratio: 0.18,
            toward_headboard: false,
            tier3_strategy: strategy,
            kalman: limb_kp(),
            inferred_base_confidence: 0.15,
            mask_extreme_offset: 0.05,
        },
    )
}

// ── Tier 1 tests (Head) ─────────────────────────────────────

#[test]
fn facial_keypoints_measured() {
    let est = head_estimator();
    let mut t = make_track(false, 0, 0);
    with_keypoints(
        &mut t,
        &[
            (KP_NOSE, 0.5, 0.15, 0.9),
            (KP_LEFT_EYE, 0.48, 0.13, 0.8),
            (KP_RIGHT_EYE, 0.52, 0.13, 0.8),
        ],
    );
    let part = est.estimate(&mut t, 1_000_000_000, 0, 0);
    assert_eq!(part.part_id, PartId::Head.to_u8());
    assert_eq!(part.provenance, Provenance::Measured.to_u8());
    assert!(part.confidence >= 0.8);
    assert_eq!(part.age_ms, 0);
}

#[test]
fn facial_keypoints_below_threshold_not_used() {
    let est = HeadEstimator::new(
        &bed_zone(),
        HeadConfig {
            min_face_conf: 0.9,
            min_shoulder_conf: 0.3,
            head_shoulder_ratio: 0.12,
            max_interpolation_ms: 2000,
            kalman_pos_noise: 5e-4,
            kalman_vel_noise: 1e-3,
            kalman_meas_noise: 5e-3,
            kalman_vel_decay: 1.0,
            kalman_init_uncert: 1.0,
            max_dt_secs: 2.0,
            conf_decay_per_sec: 0.5,
            inferred_base_confidence: 0.35,
            mask_extreme_offset: 0.05,
        },
    );
    let mut t = make_track(false, 0, 0);
    with_keypoints(
        &mut t,
        &[(KP_NOSE, 0.5, 0.15, 0.2), (KP_LEFT_EYE, 0.48, 0.13, 0.2)],
    );
    let part = est.estimate(&mut t, 1_000_000_000, 0, 0);
    assert_eq!(part.provenance, Provenance::InferredFromPrior.to_u8());
}

// ── Tier 2 tests (Head) ─────────────────────────────────────

#[test]
fn shoulder_extrapolation_interpolated() {
    let est = head_estimator();
    let mut t = make_track(false, 0, 0);
    with_keypoints(
        &mut t,
        &[
            (KP_LEFT_SHOULDER, 0.45, 0.30, 0.8),
            (KP_RIGHT_SHOULDER, 0.55, 0.30, 0.8),
        ],
    );
    let part = est.estimate(&mut t, 2_000_000_000, 0, 0);
    assert_eq!(part.provenance, Provenance::Interpolated.to_u8());
    let (x, y) = part.point_xy().unwrap();
    assert!((x - 0.5).abs() < 0.02, "head x should be between shoulders");
    assert!(y < 0.30, "head y should be above shoulders");
}

#[test]
fn shoulder_extrapolation_one_missing() {
    let est = head_estimator();
    let mut t = make_track(false, 0, 0);
    with_keypoints(&mut t, &[(KP_LEFT_SHOULDER, 0.5, 0.30, 0.8)]);
    let part = est.estimate(&mut t, 1_000_000_000, 0, 0);
    assert_ne!(part.provenance, Provenance::Interpolated.to_u8());
}

// ── Tier 3 tests (Head) ─────────────────────────────────────

#[test]
fn mask_extreme_inferred() {
    let est = head_estimator();
    let mut t = make_track(true, 1920, 1080);
    let part = est.estimate(&mut t, 1_000_000_000, 1920, 1080);
    assert_eq!(part.provenance, Provenance::InferredFromPrior.to_u8());
    let (x, y) = part.point_xy().unwrap();
    assert!(y < 0.3, "head extreme should be toward cabecera");
    let _ = x;
}

#[test]
fn mask_extreme_no_mask_falls_through() {
    let est = head_estimator();
    let mut t = make_track(false, 1920, 1080);
    let part = est.estimate(&mut t, 1_000_000_000, 1920, 1080);
    assert_eq!(part.provenance, Provenance::InferredFromPrior.to_u8());
}

// ── Kalman coasting ─────────────────────────────────────────

#[test]
fn head_kalman_persists_across_frames() {
    let est = head_estimator();
    let mut t = make_track(false, 0, 0);
    with_keypoints(&mut t, &[(KP_NOSE, 0.5, 0.15, 0.9)]);
    let p1 = est.estimate(&mut t, 1_000_000_000, 0, 0);
    assert_eq!(p1.provenance, Provenance::Measured.to_u8());
    let (x1, y1) = p1.point_xy().unwrap();

    let mut t2 = t;
    t2.test_clear_keypoints();
    let p2 = est.estimate(&mut t2, 1_200_000_000, 0, 0);
    let (x2, y2) = p2.point_xy().unwrap();
    assert!((x1 - x2).abs() < 0.1, "coasted position near original");
    assert!((y1 - y2).abs() < 0.1, "coasted position near original");
    assert!(p2.age_ms >= 200);
}

#[test]
fn confidence_decays_with_age() {
    let est = HeadEstimator::new(
        &bed_zone(),
        HeadConfig {
            min_face_conf: 0.3,
            min_shoulder_conf: 0.3,
            head_shoulder_ratio: 0.12,
            max_interpolation_ms: 2000,
            kalman_pos_noise: 5e-4,
            kalman_vel_noise: 1e-3,
            kalman_meas_noise: 5e-3,
            kalman_vel_decay: 1.0,
            kalman_init_uncert: 1.0,
            max_dt_secs: 2.0,
            conf_decay_per_sec: 1.0,
            inferred_base_confidence: 0.35,
            mask_extreme_offset: 0.05,
        },
    );
    let mut t = make_track(false, 0, 0);
    with_keypoints(&mut t, &[(KP_NOSE, 0.5, 0.15, 0.9)]);
    let p1 = est.estimate(&mut t, 1_000_000_000, 0, 0);
    assert!(p1.confidence > 0.8, "fresh measurement confidence high");

    t.test_clear_keypoints();
    let p2 = est.estimate(&mut t, 3_000_000_000, 0, 0);
    assert!(p2.confidence < 0.5, "confidence decayed after 2s coast");
}

#[test]
fn interpolated_sets_base_confidence() {
    let est = head_estimator();
    let mut t = make_track(false, 0, 0);
    with_keypoints(
        &mut t,
        &[
            (KP_LEFT_SHOULDER, 0.45, 0.30, 0.7),
            (KP_RIGHT_SHOULDER, 0.55, 0.30, 0.8),
        ],
    );
    let part = est.estimate(&mut t, 2_000_000_000, 0, 0);
    assert_eq!(part.provenance, Provenance::Interpolated.to_u8());
    assert!(
        part.confidence > 0.5 && part.confidence < 0.8,
        "interpolated confidence should be ~0.75 base, decayed slightly: got {}",
        part.confidence
    );
}

#[test]
fn max_interpolation_ms_floors_confidence() {
    let est = HeadEstimator::new(
        &bed_zone(),
        HeadConfig {
            min_face_conf: 0.3,
            min_shoulder_conf: 0.3,
            head_shoulder_ratio: 0.12,
            max_interpolation_ms: 500,
            kalman_pos_noise: 5e-4,
            kalman_vel_noise: 1e-3,
            kalman_meas_noise: 5e-3,
            kalman_vel_decay: 1.0,
            kalman_init_uncert: 1.0,
            max_dt_secs: 2.0,
            conf_decay_per_sec: 0.5,
            inferred_base_confidence: 0.35,
            mask_extreme_offset: 0.05,
        },
    );
    let mut t = make_track(false, 0, 0);
    with_keypoints(&mut t, &[(KP_NOSE, 0.5, 0.15, 0.9)]);
    let p1 = est.estimate(&mut t, 1_000_000_000, 0, 0);
    assert!(p1.confidence > 0.8, "fresh measured");

    t.test_clear_keypoints();
    let p2 = est.estimate(&mut t, 2_000_000_000, 0, 0);
    assert_eq!(
        p2.confidence, 0.0,
        "confidence floored after exceeding max_interp"
    );
}

#[test]
fn shoulder_sign_follows_bed_orientation() {
    let reversed = BedZone::from_vertices(&[
        Point::new(0.1, 0.9),
        Point::new(0.9, 0.9),
        Point::new(0.85, 0.1),
        Point::new(0.15, 0.1),
    ])
    .unwrap();
    let est = HeadEstimator::new(
        &reversed,
        HeadConfig {
            min_face_conf: 0.3,
            min_shoulder_conf: 0.3,
            head_shoulder_ratio: 0.12,
            max_interpolation_ms: 2000,
            kalman_pos_noise: 5e-4,
            kalman_vel_noise: 1e-3,
            kalman_meas_noise: 5e-3,
            kalman_vel_decay: 1.0,
            kalman_init_uncert: 1.0,
            max_dt_secs: 2.0,
            conf_decay_per_sec: 0.5,
            inferred_base_confidence: 0.35,
            mask_extreme_offset: 0.05,
        },
    );
    let mut t = make_track(false, 0, 0);
    with_keypoints(
        &mut t,
        &[
            (KP_LEFT_SHOULDER, 0.45, 0.30, 0.8),
            (KP_RIGHT_SHOULDER, 0.55, 0.30, 0.8),
        ],
    );
    let part = est.estimate(&mut t, 1_000_000_000, 0, 0);
    assert_eq!(part.provenance, Provenance::Interpolated.to_u8());
    let (_, y) = part.point_xy().unwrap();
    assert!(
        y > 0.30,
        "head should be below shoulders for reversed bed zone, got {y}"
    );
}

// ── BedZone / geometry tests ────────────────────────────────

#[test]
fn mask_clamps_to_bed_zone_boundary() {
    let bed = BedZone::from_vertices(&[
        Point::new(0.1, 0.1),
        Point::new(0.9, 0.1),
        Point::new(0.85, 0.9),
        Point::new(0.15, 0.9),
    ])
    .unwrap();
    let (cx, cy) = bed.clamp(0.5, 0.06);
    assert!(cy >= 0.1, "clamped y should be inside bed zone, got {cy}");
    assert!(
        (cx - 0.5).abs() < 1e-6,
        "clamped x should stay at 0.5, got {cx}"
    );
}

#[test]
fn closest_point_on_segment_math() {
    let (cx, cy) = BedZone::closest_point_on_segment(5.0, 3.0, 0.0, 0.0, 10.0, 0.0);
    assert!((cx - 5.0).abs() < 1e-6, "x should be 5, got {cx}");
    assert!((cy - 0.0).abs() < 1e-6, "y should be 0, got {cy}");

    let (cx, _cy) = BedZone::closest_point_on_segment(-1.0, 0.0, 0.0, 0.0, 10.0, 0.0);
    assert!((cx - 0.0).abs() < 1e-6, "clamped to start, got {cx}");

    let (cx, cy) = BedZone::closest_point_on_segment(5.0, 5.0, 2.0, 2.0, 2.0, 2.0);
    assert!((cx - 2.0).abs() < 1e-6, "degenerate segment, got {cx}");
    assert!((cy - 2.0).abs() < 1e-6, "degenerate segment, got {cy}");
}

#[cfg(feature = "signal-primitives")]
#[test]
fn kalman_trait_parity_native_vs_signal() {
    use crate::kalman_signal::SignalKalman;

    fn drive<K: KalmanFilter>() -> (f32, f32) {
        let noise_pos = 5e-4;
        let noise_vel = 1e-3;
        let noise_meas = 5e-3;
        let initial_unc = 1.0;
        let vel_decay = 1.0;
        let w = 0.08;
        let h = 0.10;
        let mut kf = K::new(
            noise_pos,
            noise_vel,
            noise_meas,
            initial_unc,
            vel_decay,
            0.5,
            0.15,
            w,
            h,
        );
        for (cx, cy) in [(0.50, 0.15), (0.52, 0.14), (0.51, 0.16)] {
            kf.predict(0.1);
            kf.update(cx, cy, w, h);
        }
        kf.coast(0.1);
        (kf.cx(), kf.cy())
    }

    let (ncx, ncy) = drive::<BboxKalman>();
    let (scx, scy) = drive::<SignalKalman>();
    let eps = 0.025;
    assert!(
        (ncx - scx).abs() < eps,
        "Kalman parity cx: native={ncx:.6} signal={scx:.6}"
    );
    assert!(
        (ncy - scy).abs() < eps,
        "Kalman parity cy: native={ncy:.6} signal={scy:.6}"
    );
}

// ── LimbEstimator tests (C2) ────────────────────────────────

#[test]
fn hand_tier1_wrist_measured() {
    let est = hand_l_estimator(Tier3Strategy::Coast);
    let mut t = make_track(false, 0, 0);
    with_keypoints(&mut t, &[(9, 0.6, 0.3, 0.8)]);
    let part = est.estimate(&mut t, 1_000_000_000, 0, 0, &sentinel_torso());
    assert_eq!(part.part_id, PartId::HandL.to_u8());
    assert_eq!(part.provenance, Provenance::Measured.to_u8());
    assert!(part.confidence >= 0.7);
    assert_eq!(part.age_ms, 0);
}

#[test]
fn foot_tier1_ankle_measured() {
    let est = foot_l_estimator(Tier3Strategy::Coast);
    let mut t = make_track(false, 0, 0);
    with_keypoints(&mut t, &[(15, 0.5, 0.8, 0.7)]);
    let part = est.estimate(&mut t, 1_000_000_000, 0, 0, &sentinel_torso());
    assert_eq!(part.part_id, PartId::FootL.to_u8());
    assert_eq!(part.provenance, Provenance::Measured.to_u8());
    assert_eq!(part.age_ms, 0);
}

#[test]
fn hand_tier2_elbow_extrapolation() {
    let est = hand_l_estimator(Tier3Strategy::Coast);
    let mut t = make_track(false, 0, 0);
    with_keypoints(&mut t, &[(5, 0.4, 0.2, 0.8), (7, 0.45, 0.25, 0.8)]);
    let part = est.estimate(&mut t, 2_000_000_000, 0, 0, &sentinel_torso());
    assert_eq!(part.provenance, Provenance::Interpolated.to_u8());
    let (x, y) = part.point_xy().unwrap();
    assert!(x > 0.45, "wrist x should be beyond elbow");
    assert!(y > 0.25, "wrist y should be beyond elbow toward headboard");
}

#[test]
fn foot_tier2_knee_extrapolation() {
    let est = foot_l_estimator(Tier3Strategy::Coast);
    let mut t = make_track(false, 0, 0);
    with_keypoints(&mut t, &[(11, 0.45, 0.6, 0.8), (13, 0.46, 0.7, 0.8)]);
    let part = est.estimate(&mut t, 2_000_000_000, 0, 0, &sentinel_torso());
    assert_eq!(part.provenance, Provenance::Interpolated.to_u8());
    let (_, y) = part.point_xy().unwrap();
    assert!(y > 0.7, "ankle y should be below knee toward footboard");
}

#[test]
fn hand_tier1_below_threshold_falls_to_coast() {
    let est = hand_l_estimator(Tier3Strategy::Coast);
    let mut t = make_track(false, 0, 0);
    with_keypoints(&mut t, &[(9, 0.6, 0.3, 0.1)]);
    let part = est.estimate(&mut t, 1_000_000_000, 0, 0, &sentinel_torso());
    assert_eq!(part.provenance, Provenance::InferredFromPrior.to_u8());
}

#[test]
fn foot_tier3_mask_extreme_inferred() {
    let est = foot_l_estimator(Tier3Strategy::Mask);
    let mut t = make_track(true, 1920, 1080);
    let part = est.estimate(&mut t, 1_000_000_000, 1920, 1080, &sentinel_torso());
    assert_eq!(part.provenance, Provenance::InferredFromPrior.to_u8());
    let (x, y) = part.point_xy().unwrap();
    assert!(y > 0.2, "mask-extreme foot should be toward footboard");
    assert!((0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y));
}

#[test]
fn limb_confidence_decays_with_age() {
    let est = hand_l_estimator(Tier3Strategy::Coast);
    let mut t = make_track(false, 0, 0);
    with_keypoints(&mut t, &[(9, 0.6, 0.3, 0.9)]);
    let p1 = est.estimate(&mut t, 1_000_000_000, 0, 0, &sentinel_torso());
    assert!(p1.confidence >= 0.8);
    t.test_clear_keypoints();
    let p2 = est.estimate(&mut t, 3_000_000_000, 0, 0, &sentinel_torso());
    assert!(
        p2.confidence < p1.confidence,
        "confidence should decay over time"
    );
}

#[test]
fn provenance_stays_degraded_without_new_measurement() {
    let est = hand_l_estimator(Tier3Strategy::Coast);
    let mut t = make_track(false, 0, 0);
    with_keypoints(&mut t, &[(9, 0.6, 0.3, 0.8)]);
    let _ = est.estimate(&mut t, 1_000_000_000, 0, 0, &sentinel_torso());
    t.test_clear_keypoints();
    let p2 = est.estimate(&mut t, 3_000_000_000, 0, 0, &sentinel_torso());
    assert_ne!(p2.provenance, Provenance::Measured.to_u8());
}

#[test]
fn proximal_extrapolation_uses_torso_when_anchor_missing() {
    // No shoulder keypoint — anchor is missing. The torso center should
    // provide a better direction than the generic bed axis.
    let est = hand_l_estimator(Tier3Strategy::Coast);
    let mut t = make_track(false, 0, 0);
    // Left elbow at (0.35, 0.40) — to the left and slightly above torso center
    with_keypoints(&mut t, &[(7, 0.35, 0.40, 0.8)]);
    // Torso centered at (0.5, 0.45)
    let torso = valid_torso_bbox(0.5, 0.45, 0.3, 0.25);

    let part = est.estimate(&mut t, 1_000_000_000, 0, 0, &torso);
    assert_eq!(part.provenance, Provenance::Interpolated.to_u8());
    let (x, y) = part.point_xy().unwrap();
    // Elbow→Torso direction is left+up. Distal should be further left+up from elbow.
    // With bed_direction fallback, x would stay near 0.35 (no lateral component).
    // With torso anchor, x should be < 0.35 (further left).
    assert!(
        x < 0.35,
        "torso-anchored extrapolation pulls distal left of elbow (x={x}, elbow=0.35)"
    );
    // Hand should be above elbow (toward headboard from torso position)
    assert!(
        y < 0.40,
        "torso-anchored extrapolation pulls distal above elbow (y={y}, elbow=0.40)"
    );
}

#[test]
fn proximal_extrapolation_falls_back_to_bed_when_torso_sentinel() {
    let est = hand_l_estimator(Tier3Strategy::Coast);
    let mut t = make_track(false, 0, 0);
    // Only elbow — no shoulder. Torso is sentinel (age_ms == u32::MAX).
    with_keypoints(&mut t, &[(7, 0.45, 0.50, 0.8)]);

    let part = est.estimate(&mut t, 1_000_000_000, 0, 0, &sentinel_torso());
    assert_eq!(part.provenance, Provenance::Interpolated.to_u8());
    let (x, _y) = part.point_xy().unwrap();
    // Bed direction fallback: toward headboard = (0, -1) for default bed.
    // No lateral component → x stays at elbow x.
    assert!(
        (x - 0.45).abs() < 1e-4,
        "sentinel torso falls back to bed direction — no lateral shift (x={x})"
    );
}

#[test]
fn body_estimators_populates_all_parts() {
    let head = head_estimator();
    let torso = TorsoEstimator::new(
        &bed_zone(),
        TorsoConfig {
            min_entity_conf: 0.3,
            torso_height_ratio: 0.4,
            torso_width_ratio: 0.8,
            mask_width_scale: 0.7,
            mask_height_scale: 0.6,
            conf_decay_per_sec: 0.5,
            max_interpolation_ms: 2000,
            max_dt_secs: 2.0,
            inferred_base_confidence: 0.5,
            interpolation_margin_ratio: 0.3,
        },
    );
    let hand_l = hand_l_estimator(Tier3Strategy::Coast);
    let hand_r = LimbEstimator::new(
        &bed_zone(),
        LimbConfig {
            limb_id: LimbId::HandR,
            distal_kp_idx: 10,
            proximal_kp_idx: 8,
            anchor_kp_idx: 6,
            min_distal_conf: 0.3,
            min_proximal_conf: 0.3,
            distal_ratio: 0.15,
            toward_headboard: true,
            tier3_strategy: Tier3Strategy::Coast,
            kalman: limb_kp(),
            inferred_base_confidence: 0.15,
            mask_extreme_offset: 0.05,
        },
    );
    let foot_l = foot_l_estimator(Tier3Strategy::Coast);
    let foot_r = LimbEstimator::new(
        &bed_zone(),
        LimbConfig {
            limb_id: LimbId::FootR,
            distal_kp_idx: 16,
            proximal_kp_idx: 14,
            anchor_kp_idx: 12,
            min_distal_conf: 0.3,
            min_proximal_conf: 0.3,
            distal_ratio: 0.18,
            toward_headboard: false,
            tier3_strategy: Tier3Strategy::Coast,
            kalman: limb_kp(),
            inferred_base_confidence: 0.15,
            mask_extreme_offset: 0.05,
        },
    );
    let mut estimators = BodyEstimators::new(head, torso, hand_l, hand_r, foot_l, foot_r);

    let mut t = make_track(false, 0, 0);
    with_keypoints(
        &mut t,
        &[
            (0, 0.5, 0.15, 0.9),
            (9, 0.6, 0.3, 0.8),
            (10, 0.7, 0.3, 0.8),
            (15, 0.5, 0.8, 0.7),
            (16, 0.6, 0.8, 0.7),
        ],
    );
    // Set track as confirmed with fresh detection so torso provenance = Measured
    t.missed_frames = 0;
    t.smoothed_confidence = 0.8;
    let parts = estimators.estimate_all(&mut t, 1_000_000_000, 0, 0);

    assert_eq!(
        parts[PartId::Head as usize].provenance,
        Provenance::Measured.to_u8()
    );
    assert!(
        parts[PartId::Torso as usize].age_ms < u32::MAX,
        "torso should be populated (C3)"
    );
    assert_eq!(
        parts[PartId::Torso as usize].primitive_kind,
        1,
        "torso primitive should be BBox (1)"
    );
    assert_eq!(
        parts[PartId::HandL as usize].provenance,
        Provenance::Measured.to_u8()
    );
    assert_eq!(
        parts[PartId::HandR as usize].provenance,
        Provenance::Measured.to_u8()
    );
    assert_eq!(
        parts[PartId::FootL as usize].provenance,
        Provenance::Measured.to_u8()
    );
    assert_eq!(
        parts[PartId::FootR as usize].provenance,
        Provenance::Measured.to_u8()
    );
}

// ── TorsoEstimator tests (C3) ──────────────────────────────

fn torso_estimator() -> TorsoEstimator {
    TorsoEstimator::new(
        &bed_zone(),
        TorsoConfig {
            min_entity_conf: 0.3,
            torso_height_ratio: 0.4,
            torso_width_ratio: 0.8,
            mask_width_scale: 0.7,
            mask_height_scale: 0.6,
            conf_decay_per_sec: 0.5,
            max_interpolation_ms: 2000,
            max_dt_secs: 2.0,
            inferred_base_confidence: 0.5,
            interpolation_margin_ratio: 0.3,
        },
    )
}

#[test]
fn torso_bbox_measured_when_fresh_detection() {
    let est = torso_estimator();
    let mut t = make_track(false, 0, 0);
    t.missed_frames = 0;
    t.smoothed_confidence = 0.85;
    let head = sentinel_torso();
    let part = est.estimate(&mut t, 1_000_000_000, 0, 0, &head);
    assert_eq!(part.part_id, PartId::Torso.to_u8());
    assert_eq!(part.primitive_kind, 1, "torso primitive should be BBox");
    assert_eq!(part.provenance, Provenance::Measured.to_u8());
    assert_eq!(part.age_ms, 0);
    assert!(
        part.confidence >= 0.8,
        "fresh detection confidence >= entity conf"
    );
    let (cx, cy, w, h) = part.bbox_cxcywh().expect("torso should have BBox geometry");
    assert!((0.0..=1.0).contains(&cx), "cx in norm range");
    assert!((0.0..=1.0).contains(&cy), "cy in norm range");
    assert!(w > 0.0 && w <= 1.0, "w positive and bounded");
    assert!(h > 0.0 && h <= 1.0, "h positive and bounded");
}

#[test]
fn torso_inferred_when_coasting() {
    let est = torso_estimator();
    let mut t = make_track(false, 0, 0);
    t.missed_frames = 2;
    t.smoothed_confidence = 0.6;
    let head = sentinel_torso();
    let part = est.estimate(&mut t, 1_000_000_000, 0, 0, &head);
    assert_eq!(part.provenance, Provenance::InferredFromPrior.to_u8());
    assert!(part.age_ms > 0, "coasting torso should have non-zero age");
}

#[test]
fn torso_confidence_decays_with_age() {
    let est = TorsoEstimator::new(
        &bed_zone(),
        TorsoConfig {
            min_entity_conf: 0.3,
            torso_height_ratio: 0.4,
            torso_width_ratio: 0.8,
            mask_width_scale: 0.7,
            mask_height_scale: 0.6,
            conf_decay_per_sec: 1.0,
            max_interpolation_ms: 2000,
            max_dt_secs: 2.0,
            inferred_base_confidence: 0.5,
            interpolation_margin_ratio: 0.3,
        },
    );
    let head = sentinel_torso();

    let mut t = make_track(false, 0, 0);
    t.missed_frames = 0;
    t.smoothed_confidence = 0.9;
    let p1 = est.estimate(&mut t, 1_000_000_000, 0, 0, &head);
    assert!(p1.confidence >= 0.8, "fresh measured confidence high");

    t.missed_frames = 1;
    let p2 = est.estimate(&mut t, 1_500_000_000, 0, 0, &head);
    assert!(
        p2.confidence < 0.5,
        "confidence decayed after 500ms coast, got {}",
        p2.confidence
    );
    assert!(
        p2.confidence > 0.0,
        "confidence not floored (within window)"
    );
    assert_eq!(p2.provenance, Provenance::InferredFromPrior.to_u8());
}

// ── MhpEstimator tests (C3) ──────────────────────────────────

use super::mhp::{MhpConfig, MhpEstimator};

fn mhp_estimator() -> MhpEstimator {
    MhpEstimator::new(
        &bed_zone(),
        MhpConfig {
            fusion_boost: 1.15,
            head_height_ratio: 0.25,
            torso_height_ratio: 0.40,
        },
    )
}

#[test]
fn mhp_confidence_boost_when_keypoint_inside_region() {
    let mhp = mhp_estimator();
    let mut t = make_track(false, 0, 0);
    // Position entity bbox near (0.5, 0.4), 0.3 wide, 0.5 tall
    // Head keypoint at (0.5, 0.3) should be inside the derived head region
    with_keypoints(&mut t, &[(KP_NOSE, 0.5, 0.3, 0.9)]);
    let head_est = head_estimator();
    let head_part = head_est.estimate(&mut t, 1_000_000_000, 0, 0);
    let original_conf = head_part.confidence;

    let mut parts = [mana_types::staging::body::BodyPartV1::default(); 6];
    parts[PartId::Head as usize] = head_part;

    mhp.refine(&mut parts, &t, 0, 0);

    let refined_conf = parts[PartId::Head as usize].confidence;
    assert!(
        refined_conf > original_conf,
        "MHP should boost confidence when keypoint is inside derived region: {} -> {}",
        original_conf,
        refined_conf
    );
}

#[test]
fn mhp_no_boost_when_keypoint_outside_region() {
    let mhp = mhp_estimator();
    let mut t = make_track(false, 0, 0);
    // Keypoint far outside entity bbox — should not be inside derived region
    with_keypoints(&mut t, &[(KP_NOSE, 0.95, 0.95, 0.9)]);
    let head_est = head_estimator();
    let head_part = head_est.estimate(&mut t, 1_000_000_000, 0, 0);
    let original_conf = head_part.confidence;

    let mut parts = [mana_types::staging::body::BodyPartV1::default(); 6];
    parts[PartId::Head as usize] = head_part;

    mhp.refine(&mut parts, &t, 0, 0);

    let refined_conf = parts[PartId::Head as usize].confidence;
    assert!(
        (refined_conf - original_conf).abs() < 1e-6,
        "MHP should not boost when keypoint is outside region"
    );
}

#[test]
fn mhp_skips_sentinel_parts() {
    let mhp = mhp_estimator();
    let t = make_track(false, 0, 0);

    // All parts are sentinel (age_ms = u32::MAX)
    let mut parts = [mana_types::staging::body::BodyPartV1::default(); 6];
    for p in &mut parts {
        assert_eq!(p.age_ms, u32::MAX);
    }

    mhp.refine(&mut parts, &t, 0, 0);

    for p in &parts {
        assert_eq!(p.confidence, 0.0, "sentinel parts should not be modified");
    }
}

#[test]
fn mhp_enabled_via_with_mhp() {
    let head = head_estimator();
    let torso = torso_estimator();
    let hand_l = hand_l_estimator(Tier3Strategy::Coast);
    let hand_r = LimbEstimator::new(
        &bed_zone(),
        LimbConfig {
            limb_id: LimbId::HandR,
            distal_kp_idx: 10,
            proximal_kp_idx: 8,
            anchor_kp_idx: 6,
            min_distal_conf: 0.3,
            min_proximal_conf: 0.3,
            distal_ratio: 0.15,
            toward_headboard: true,
            tier3_strategy: Tier3Strategy::Coast,
            kalman: limb_kp(),
            inferred_base_confidence: 0.15,
            mask_extreme_offset: 0.05,
        },
    );
    let foot_l = foot_l_estimator(Tier3Strategy::Coast);
    let foot_r = LimbEstimator::new(
        &bed_zone(),
        LimbConfig {
            limb_id: LimbId::FootR,
            distal_kp_idx: 16,
            proximal_kp_idx: 14,
            anchor_kp_idx: 12,
            min_distal_conf: 0.3,
            min_proximal_conf: 0.3,
            distal_ratio: 0.18,
            toward_headboard: false,
            tier3_strategy: Tier3Strategy::Coast,
            kalman: limb_kp(),
            inferred_base_confidence: 0.15,
            mask_extreme_offset: 0.05,
        },
    );
    let mut estimators =
        BodyEstimators::new(head, torso, hand_l, hand_r, foot_l, foot_r).with_mhp(mhp_estimator());

    let mut t = make_track(false, 0, 0);
    with_keypoints(
        &mut t,
        &[
            (0, 0.5, 0.15, 0.9),
            (9, 0.6, 0.3, 0.8),
            (10, 0.7, 0.3, 0.8),
            (15, 0.5, 0.8, 0.7),
            (16, 0.6, 0.8, 0.7),
        ],
    );
    t.missed_frames = 0;
    t.smoothed_confidence = 0.8;
    let parts = estimators.estimate_all(&mut t, 1_000_000_000, 0, 0);

    assert!(
        parts[PartId::Head as usize].age_ms < u32::MAX,
        "head should be populated with MHP enabled"
    );
    assert!(
        parts[PartId::Torso as usize].age_ms < u32::MAX,
        "torso should be populated with MHP enabled"
    );
    assert!(parts[PartId::Head as usize].confidence > 0.0);
}

#[test]
fn mhp_disabled_by_default_is_noop() {
    let head = head_estimator();
    let torso = torso_estimator();
    let hand_l = hand_l_estimator(Tier3Strategy::Coast);
    let hand_r = LimbEstimator::new(
        &bed_zone(),
        LimbConfig {
            limb_id: LimbId::HandR,
            distal_kp_idx: 10,
            proximal_kp_idx: 8,
            anchor_kp_idx: 6,
            min_distal_conf: 0.3,
            min_proximal_conf: 0.3,
            distal_ratio: 0.15,
            toward_headboard: true,
            tier3_strategy: Tier3Strategy::Coast,
            kalman: limb_kp(),
            inferred_base_confidence: 0.15,
            mask_extreme_offset: 0.05,
        },
    );
    let foot_l = foot_l_estimator(Tier3Strategy::Coast);
    let foot_r = LimbEstimator::new(
        &bed_zone(),
        LimbConfig {
            limb_id: LimbId::FootR,
            distal_kp_idx: 16,
            proximal_kp_idx: 14,
            anchor_kp_idx: 12,
            min_distal_conf: 0.3,
            min_proximal_conf: 0.3,
            distal_ratio: 0.18,
            toward_headboard: false,
            tier3_strategy: Tier3Strategy::Coast,
            kalman: limb_kp(),
            inferred_base_confidence: 0.15,
            mask_extreme_offset: 0.05,
        },
    );
    let mut estimators_no_mhp = BodyEstimators::new(
        head.clone(),
        torso.clone(),
        hand_l.clone(),
        hand_r.clone(),
        foot_l.clone(),
        foot_r.clone(),
    );

    let mut t1 = make_track(false, 0, 0);
    with_keypoints(&mut t1, &[(0, 0.5, 0.15, 0.9), (9, 0.6, 0.3, 0.8)]);
    t1.missed_frames = 0;
    t1.smoothed_confidence = 0.8;
    let parts_no_mhp = estimators_no_mhp.estimate_all(&mut t1, 1_000_000_000, 0, 0);

    let mut estimators_mhp =
        BodyEstimators::new(head, torso, hand_l, hand_r, foot_l, foot_r).with_mhp(mhp_estimator());

    let mut t2 = make_track(false, 0, 0);
    with_keypoints(&mut t2, &[(0, 0.5, 0.15, 0.9), (9, 0.6, 0.3, 0.8)]);
    t2.missed_frames = 0;
    t2.smoothed_confidence = 0.8;
    let parts_mhp = estimators_mhp.estimate_all(&mut t2, 1_000_000_000, 0, 0);

    // Head confidence may differ (MHP may boost), but structure should be identical
    assert_eq!(
        parts_mhp[PartId::Head as usize].part_id,
        parts_no_mhp[PartId::Head as usize].part_id
    );
    assert_eq!(
        parts_mhp[PartId::Head as usize].provenance,
        parts_no_mhp[PartId::Head as usize].provenance
    );
    // Position should be identical — MHP only adjusts confidence
    let (x1, y1) = parts_mhp[PartId::Head as usize].point_xy().unwrap();
    let (x2, y2) = parts_no_mhp[PartId::Head as usize].point_xy().unwrap();
    assert!((x1 - x2).abs() < 1e-6, "MHP should not change position");
    assert!((y1 - y2).abs() < 1e-6, "MHP should not change position");
}

// ── Calibration drift tests ─────────────────────────────────────────────

/// Build a Measured head point at (cx, cy).
fn measured_head(cx: f32, cy: f32) -> mana_types::staging::body::BodyPartV1 {
    mana_types::staging::body::BodyPartV1::with_point(
        PartId::Head,
        cx,
        cy,
        Provenance::Measured,
        0.9,
        0,
    )
}

/// Build a Measured torso BBox with center (cx, cy).
fn measured_torso(cx: f32, cy: f32) -> mana_types::staging::body::BodyPartV1 {
    mana_types::staging::body::BodyPartV1::with_bbox(
        PartId::Torso,
        cx,
        cy,
        0.3,
        0.5,
        Provenance::Measured,
        0.85,
        0,
    )
}

/// Build a parts array with all sentinel slots.
fn sentinel_parts() -> [mana_types::staging::body::BodyPartV1; 6] {
    Default::default()
}

fn calib_config() -> CalibrationDriftConfig {
    CalibrationDriftConfig {
        ema_alpha: 0.5,
        drift_threshold: 0.03,
        confirm_count: 4,
        warmup_frames: 2,
    }
}

/// Warmup: no drift detected until warmup_frames Measured frames seen.
#[test]
fn calibration_warmup_does_not_detect_before_baseline() {
    let mut det = CalibrationDriftDetector::new(&bed_zone(), calib_config());
    let mut parts = sentinel_parts();
    parts[PartId::Head as usize] = measured_head(0.5, 0.2); // near headboard
    parts[PartId::Torso as usize] = measured_torso(0.5, 0.5); // bed center

    // warmup_frames = 2, so frame 0 and 1 are warmup.
    assert!(!det.evaluate(&parts, 42, 120));
    assert!(!det.evaluate(&parts, 42, 121));
    // Frame 2 = first frame post-warmup.
    assert!(!det.evaluate(&parts, 42, 122));
    assert!(!det.degraded);
}

/// Same-direction drift of both head and torso: detected.
#[test]
fn calibration_detects_mutual_drift() {
    let mut det = CalibrationDriftDetector::new(&bed_zone(), calib_config());
    // Baseline: head near headboard (y=0.2), torso at center (y=0.5).
    let mut baseline = sentinel_parts();
    baseline[PartId::Head as usize] = measured_head(0.5, 0.2);
    baseline[PartId::Torso as usize] = measured_torso(0.5, 0.5);

    // Warmup + 1 extra = 3 frames to establish stable no-drift.
    for _ in 0..5 {
        assert!(!det.evaluate(&baseline, 42, 120));
    }
    assert!(!det.degraded);

    // Drift: both head and torso shift toward footboard by 0.10 (twice threshold).
    // With alpha=0.5, EMA crosses 0.03 threshold in 1 frame, 4 consecutive = detected.
    let mut drifted = sentinel_parts();
    drifted[PartId::Head as usize] = measured_head(0.5, 0.30);
    drifted[PartId::Torso as usize] = measured_torso(0.5, 0.60);
    assert!(!det.evaluate(&drifted, 42, 130));
    assert!(!det.evaluate(&drifted, 42, 131));
    assert!(!det.evaluate(&drifted, 42, 132));
    assert!(det.evaluate(&drifted, 42, 133));
    assert!(det.degraded);
    // subsequent frames: degraded stays latched
    assert!(!det.evaluate(&drifted, 42, 134));
    assert!(det.degraded);
    assert!(!det.evaluate(&baseline, 42, 135));
    assert!(det.degraded);
}

/// Head-only drift (no torso) should NOT trigger: patient moved, not camera.
#[test]
fn calibration_head_only_is_not_drift() {
    let mut det = CalibrationDriftDetector::new(&bed_zone(), calib_config());
    let mut base = sentinel_parts();
    base[PartId::Head as usize] = measured_head(0.5, 0.2);
    base[PartId::Torso as usize] = measured_torso(0.5, 0.5);
    for _ in 0..5 {
        det.evaluate(&base, 42, 120);
    }

    let mut head_only = sentinel_parts();
    head_only[PartId::Head as usize] = measured_head(0.5, 0.28);
    head_only[PartId::Torso as usize] = measured_torso(0.5, 0.5); // stable

    for _ in 0..10 {
        assert!(!det.evaluate(&head_only, 42, 130));
    }
    assert!(!det.degraded);
}

/// Torso-only drift (no head) should NOT trigger.
#[test]
fn calibration_torso_only_is_not_drift() {
    let mut det = CalibrationDriftDetector::new(&bed_zone(), calib_config());
    let mut base = sentinel_parts();
    base[PartId::Head as usize] = measured_head(0.5, 0.2);
    base[PartId::Torso as usize] = measured_torso(0.5, 0.5);
    for _ in 0..5 {
        det.evaluate(&base, 42, 120);
    }

    let mut torso_only = sentinel_parts();
    torso_only[PartId::Head as usize] = measured_head(0.5, 0.2); // stable
    torso_only[PartId::Torso as usize] = measured_torso(0.5, 0.58);

    for _ in 0..10 {
        assert!(!det.evaluate(&torso_only, 42, 130));
    }
    assert!(!det.degraded);
}

/// Opposite-direction shift is not drift: skew, not translation.
#[test]
fn calibration_opposite_direction_is_not_drift() {
    let mut det = CalibrationDriftDetector::new(&bed_zone(), calib_config());
    let mut base = sentinel_parts();
    base[PartId::Head as usize] = measured_head(0.5, 0.2);
    base[PartId::Torso as usize] = measured_torso(0.5, 0.5);
    for _ in 0..5 {
        det.evaluate(&base, 42, 120);
    }

    let mut opposite = sentinel_parts();
    opposite[PartId::Head as usize] = measured_head(0.5, 0.26); // shifted ↓
    opposite[PartId::Torso as usize] = measured_torso(0.5, 0.44); // shifted ↑

    for _ in 0..10 {
        assert!(!det.evaluate(&opposite, 42, 130));
    }
    assert!(!det.degraded);
}

/// Interpolated provenance parts skip drift evaluation.
#[test]
fn calibration_skips_non_measured_parts() {
    let mut det = CalibrationDriftDetector::new(&bed_zone(), calib_config());
    // Warmup with Measured parts to establish baseline.
    let mut base = sentinel_parts();
    base[PartId::Head as usize] = measured_head(0.5, 0.2);
    base[PartId::Torso as usize] = measured_torso(0.5, 0.5);
    for _ in 0..5 {
        det.evaluate(&base, 42, 120);
    }

    // Drifted position but Interpolated provenance — should skip.
    let mut interp = sentinel_parts();
    interp[PartId::Head as usize] = mana_types::staging::body::BodyPartV1::with_point(
        PartId::Head,
        0.5,
        0.30,
        Provenance::Interpolated,
        0.5,
        500,
    );
    interp[PartId::Torso as usize] = measured_torso(0.5, 0.5);

    for _ in 0..10 {
        assert!(!det.evaluate(&interp, 42, 130));
    }
    assert!(!det.degraded);
}

/// Fresh track below warmup age skips drift evaluation.
#[test]
fn calibration_skips_young_tracks() {
    let mut det = CalibrationDriftDetector::new(&bed_zone(), calib_config());
    let mut parts = sentinel_parts();
    parts[PartId::Head as usize] = measured_head(0.5, 0.2);
    parts[PartId::Torso as usize] = measured_torso(0.5, 0.5);

    // warmup_frames = 2, so after warmup the evaluation starts.
    // But track age_frames = warmup_frames - 1 → should skip.
    for _ in 0..3 {
        det.evaluate(&parts, 42, 120);
    }
    // Now post-warmup, but with young track (age_frames=1 < warmup 2).
    let mut drifted = sentinel_parts();
    drifted[PartId::Head as usize] = measured_head(0.5, 0.30);
    drifted[PartId::Torso as usize] = measured_torso(0.5, 0.60);
    // confirm_count = 3, so it would be detected. But age_frames check skips.
    for _ in 0..10 {
        assert!(!det.evaluate(&drifted, 42, 0)); // age_frames=0 < warmup=2
    }
    assert!(!det.degraded);
}

/// After pinning to track A, track B is silently ignored.
#[test]
fn calibration_ignores_other_tracks_after_pinning() {
    let mut det = CalibrationDriftDetector::new(&bed_zone(), calib_config());
    let mut parts = sentinel_parts();
    parts[PartId::Head as usize] = measured_head(0.5, 0.2);
    parts[PartId::Torso as usize] = measured_torso(0.5, 0.5);

    // Warmup + stable on track 1.
    for _ in 0..5 {
        det.evaluate(&parts, 1, 120);
    }

    // Drift on track 2 (different ID) — should be ignored.
    let mut drifted = sentinel_parts();
    drifted[PartId::Head as usize] = measured_head(0.5, 0.35);
    drifted[PartId::Torso as usize] = measured_torso(0.5, 0.65);
    for _ in 0..20 {
        assert!(
            !det.evaluate(&drifted, 2, 130),
            "track 2 should be ignored after pinning to track 1"
        );
    }
    assert!(!det.degraded);
}

/// If the monitored track disappears for warmup_frames evaluations,
/// pinning resets and a new track can be picked up.
#[test]
fn calibration_resets_pinning_when_track_disappears() {
    let mut det = CalibrationDriftDetector::new(&bed_zone(), calib_config());
    let mut parts = sentinel_parts();
    parts[PartId::Head as usize] = measured_head(0.5, 0.2);
    parts[PartId::Torso as usize] = measured_torso(0.5, 0.5);

    // Warmup on track 1.
    for _ in 0..5 {
        det.evaluate(&parts, 1, 120);
    }

    // Track 1 disappears — send wrong track_id for warmup_frames evaluations.
    // warmup_frames=2, so 2 wrong-track frames triggers reset.
    assert!(!det.evaluate(&parts, 2, 130));
    assert!(!det.evaluate(&parts, 2, 131));

    // Now pinning has reset. Track 3 appears — should pin to it.
    let mut new_parts = sentinel_parts();
    new_parts[PartId::Head as usize] = measured_head(0.5, 0.2);
    new_parts[PartId::Torso as usize] = measured_torso(0.5, 0.5);
    assert!(!det.evaluate(&new_parts, 3, 120));
    // Warmup again on track 3.
    assert!(!det.evaluate(&new_parts, 3, 121));
    assert!(!det.evaluate(&new_parts, 3, 122));

    // Now track 2 (old wrong track) is ignored — track 3 is pinned.
    let mut drifted = sentinel_parts();
    drifted[PartId::Head as usize] = measured_head(0.5, 0.35);
    drifted[PartId::Torso as usize] = measured_torso(0.5, 0.65);
    assert!(
        !det.evaluate(&drifted, 2, 130),
        "old track 2 should be ignored after pinning to track 3"
    );
}

/// Non-Measured frames reset the drift chain.
#[test]
fn calibration_non_measured_resets_drift_chain() {
    let mut det = CalibrationDriftDetector::new(&bed_zone(), calib_config());
    let mut base = sentinel_parts();
    base[PartId::Head as usize] = measured_head(0.5, 0.2);
    base[PartId::Torso as usize] = measured_torso(0.5, 0.5);
    for _ in 0..5 {
        det.evaluate(&base, 42, 120);
    }

    // Drift for 2 frames (confirm_count=4, so not yet detected).
    let mut drifted = sentinel_parts();
    drifted[PartId::Head as usize] = measured_head(0.5, 0.35);
    drifted[PartId::Torso as usize] = measured_torso(0.5, 0.65);
    assert!(!det.evaluate(&drifted, 42, 130));
    assert!(!det.evaluate(&drifted, 42, 131));

    // Non-Measured frame — resets drift chain.
    let mut interp = sentinel_parts();
    interp[PartId::Head as usize] = mana_types::staging::body::BodyPartV1::with_point(
        PartId::Head,
        0.5,
        0.30,
        Provenance::Interpolated,
        0.5,
        500,
    );
    interp[PartId::Torso as usize] = measured_torso(0.5, 0.5);
    assert!(!det.evaluate(&interp, 42, 132));

    // Drift again — must restart from 0, not continue from 2.
    // confirm_count=4, so need 4 consecutive frames after the reset.
    assert!(!det.evaluate(&drifted, 42, 133));
    assert!(!det.evaluate(&drifted, 42, 134));
    assert!(!det.evaluate(&drifted, 42, 135));
    // Frame 4 of drift — detected (chain was fully reset by the Interpolated frame).
    assert!(det.evaluate(&drifted, 42, 136));
    assert!(det.degraded);
}

// ── Soak tests (≥100k ticks, invariants per tick) ────────────

/// Helper: build a full BodyEstimators for soak tests.
/// Shared test estimator construction — single source of truth for all tests.
/// Uses default bed_zone and standard Kalman params.
fn test_estimators() -> BodyEstimators {
    let head = head_estimator();
    let torso = TorsoEstimator::new(
        &bed_zone(),
        TorsoConfig {
            min_entity_conf: 0.3,
            torso_height_ratio: 0.4,
            torso_width_ratio: 0.8,
            mask_width_scale: 0.7,
            mask_height_scale: 0.6,
            conf_decay_per_sec: 0.5,
            max_interpolation_ms: 2000,
            max_dt_secs: 2.0,
            inferred_base_confidence: 0.5,
            interpolation_margin_ratio: 0.3,
        },
    );
    let hand_l = hand_l_estimator(Tier3Strategy::Coast);
    let hand_r = LimbEstimator::new(
        &bed_zone(),
        LimbConfig {
            limb_id: LimbId::HandR,
            distal_kp_idx: 10,
            proximal_kp_idx: 8,
            anchor_kp_idx: 6,
            min_distal_conf: 0.3,
            min_proximal_conf: 0.3,
            distal_ratio: 0.15,
            toward_headboard: true,
            tier3_strategy: Tier3Strategy::Coast,
            kalman: limb_kp(),
            inferred_base_confidence: 0.15,
            mask_extreme_offset: 0.05,
        },
    );
    let foot_l = foot_l_estimator(Tier3Strategy::Coast);
    let foot_r = LimbEstimator::new(
        &bed_zone(),
        LimbConfig {
            limb_id: LimbId::FootR,
            distal_kp_idx: 16,
            proximal_kp_idx: 14,
            anchor_kp_idx: 12,
            min_distal_conf: 0.3,
            min_proximal_conf: 0.3,
            distal_ratio: 0.18,
            toward_headboard: false,
            tier3_strategy: Tier3Strategy::Coast,
            kalman: limb_kp(),
            inferred_base_confidence: 0.15,
            mask_extreme_offset: 0.05,
        },
    );
    BodyEstimators::new(head, torso, hand_l, hand_r, foot_l, foot_r)
}

/// Phase-based keypoint injection for soak scenarios.
///
/// Phases:
/// 0-19999:  Lying supine, face visible (measured)
/// 20000-39999: Face occluded, shoulders only (interpolated)
/// 40000-59999: Total occlusion (coast)
/// 60000-79999: Resurrection (face returns)
/// 80000-99999: Standing up (keypoints shift vertically)
fn inject_keypoints_for_tick(track: &mut Track<BboxKalman>, tick: u64) {
    let phase = tick / 20_000;
    match phase {
        0 => {
            // Lying supine: face + shoulders + hips
            with_keypoints(
                track,
                &[
                    (0, 0.50, 0.20, 0.9),  // nose
                    (1, 0.48, 0.18, 0.8),  // L eye
                    (2, 0.52, 0.18, 0.8),  // R eye
                    (5, 0.42, 0.45, 0.85), // L shoulder
                    (6, 0.58, 0.45, 0.85), // R shoulder
                    (11, 0.44, 0.65, 0.7), // L hip
                    (12, 0.56, 0.65, 0.7), // R hip
                    (9, 0.35, 0.55, 0.6),  // L wrist
                    (10, 0.65, 0.55, 0.6), // R wrist
                    (15, 0.45, 0.85, 0.5), // L ankle
                    (16, 0.55, 0.85, 0.5), // R ankle
                ],
            );
        }
        1 => {
            // Face occluded: shoulders + hips only
            with_keypoints(
                track,
                &[
                    (5, 0.42, 0.45, 0.85),
                    (6, 0.58, 0.45, 0.85),
                    (11, 0.44, 0.65, 0.7),
                    (12, 0.56, 0.65, 0.7),
                ],
            );
        }
        2 => {
            // Total occlusion: no keypoints
            with_keypoints(track, &[]);
        }
        3 => {
            // Resurrection: face returns
            with_keypoints(
                track,
                &[
                    (0, 0.50, 0.20, 0.85),
                    (1, 0.48, 0.18, 0.75),
                    (2, 0.52, 0.18, 0.75),
                    (5, 0.42, 0.45, 0.8),
                    (6, 0.58, 0.45, 0.8),
                    (11, 0.44, 0.65, 0.65),
                    (12, 0.56, 0.65, 0.65),
                ],
            );
        }
        _ => {
            // Standing up: keypoints shift vertically
            with_keypoints(
                track,
                &[
                    (0, 0.50, 0.10, 0.9),
                    (5, 0.45, 0.30, 0.85),
                    (6, 0.55, 0.30, 0.85),
                    (11, 0.46, 0.55, 0.7),
                    (12, 0.54, 0.55, 0.7),
                    (15, 0.47, 0.90, 0.5),
                    (16, 0.53, 0.90, 0.5),
                ],
            );
        }
    }
}

#[test]
#[ignore] // Run with: cargo test -p mana-track -- --ignored soak --nocapture
fn soak_lying_enter_exit_100k_ticks() {
    let mut estimators = test_estimators();
    let mut track = make_track(false, 640, 480);
    track.missed_frames = 0;
    track.smoothed_confidence = 0.8;

    for tick in 0..100_000u64 {
        let ts = 1_000_000_000i64 + (tick as i64 * 16_666_667); // ~60fps
        inject_keypoints_for_tick(&mut track, tick);
        let parts = estimators.estimate_all(&mut track, ts, 640, 480);

        for (i, part) in parts.iter().enumerate() {
            if part.age_ms == u32::MAX {
                continue; // slot not populated
            }

            // Bounds [0,1]
            if let Some((x, y)) = part.point_xy() {
                assert!(
                    x >= -0.1 && x <= 1.1,
                    "tick {tick} part {i}: x={x} out of [0,1]"
                );
                assert!(
                    y >= -0.1 && y <= 1.1,
                    "tick {tick} part {i}: y={y} out of [0,1]"
                );
            }
            if let Some((cx, cy, w, h)) = part.bbox_cxcywh() {
                assert!(
                    cx >= -0.1 && cx <= 1.1,
                    "tick {tick} part {i}: cx={cx} out of [0,1]"
                );
                assert!(
                    cy >= -0.1 && cy <= 1.1,
                    "tick {tick} part {i}: cy={cy} out of [0,1]"
                );
                assert!(
                    w >= 0.0 && h >= 0.0,
                    "tick {tick} part {i}: w={w} h={h} must be non-negative"
                );
            }

            // Confidence in range
            assert!(
                part.confidence >= 0.0 && part.confidence <= 1.0,
                "tick {tick} part {i}: confidence={} out of [0,1]",
                part.confidence
            );
        }

        // Head must always be populated after warmup (tick > 100)
        if tick > 100 {
            let head = &parts[PartId::Head as usize];
            assert!(
                head.age_ms < u32::MAX,
                "tick {tick}: Head slot empty after warmup"
            );
        }
    }
}

#[test]
#[ignore] // Run with: cargo test -p mana-track -- --ignored soak_multi --nocapture
fn soak_multi_track_30k_ticks() {
    let mut estimators = test_estimators();

    // Track 1: active with keypoints
    let mut t1 = make_track(false, 640, 480);
    t1.missed_frames = 0;
    t1.smoothed_confidence = 0.8;

    // Track 2: no data (should coast/sentinel)
    let mut t2 = make_track(false, 640, 480);
    t2.missed_frames = 10;
    t2.smoothed_confidence = 0.3;

    // Track 3: sparse data
    let mut t3 = make_track(false, 640, 480);
    t3.missed_frames = 0;
    t3.smoothed_confidence = 0.5;

    for tick in 0..30_000u64 {
        let ts = 1_000_000_000i64 + (tick as i64 * 16_666_667);

        // Track 1: full keypoints every tick
        inject_keypoints_for_tick(&mut t1, tick);
        let parts1 = estimators.estimate_all(&mut t1, ts, 640, 480);

        // Track 2: no keypoints (simulates lost track)
        with_keypoints(&mut t2, &[]);
        let parts2 = estimators.estimate_all(&mut t2, ts, 640, 480);

        // Track 3: sparse keypoints every 10th tick
        if tick % 10 == 0 {
            with_keypoints(
                &mut t3,
                &[
                    (0, 0.50, 0.20, 0.7),
                    (5, 0.45, 0.45, 0.6),
                    (6, 0.55, 0.45, 0.6),
                ],
            );
        } else {
            with_keypoints(&mut t3, &[]);
        }
        let parts3 = estimators.estimate_all(&mut t3, ts, 640, 480);

        // Verify all parts have valid confidence
        for (i, part) in parts1
            .iter()
            .chain(parts2.iter())
            .chain(parts3.iter())
            .enumerate()
        {
            if part.age_ms == u32::MAX {
                continue;
            }
            assert!(
                part.confidence >= 0.0 && part.confidence <= 1.0,
                "tick {tick} part {i}: confidence={} out of range",
                part.confidence
            );
        }
    }
}

// ── JSON fixture validation ──────────────────────────────────

#[derive(serde::Deserialize)]
struct Fixture {
    name: String,
    #[allow(dead_code)]
    description: String,
    #[serde(default)]
    #[allow(dead_code)]
    config: FixtureConfig,
    ticks: Vec<FixtureTick>,
}

#[derive(serde::Deserialize, Default)]
#[allow(dead_code)]
struct FixtureConfig {
    #[serde(default = "default_bed_zone")]
    bed_zone: Vec<[f32; 2]>,
    #[serde(default = "default_max_dt")]
    max_dt_secs: f32,
}

#[allow(dead_code)]
fn default_bed_zone() -> Vec<[f32; 2]> {
    vec![[0.1, 0.1], [0.9, 0.1], [0.85, 0.9], [0.15, 0.9]]
}
#[allow(dead_code)]
fn default_max_dt() -> f32 {
    2.0
}

#[derive(serde::Deserialize)]
struct FixtureTick {
    ts_ns: i64,
    #[serde(default)]
    frame_w: u32,
    #[serde(default)]
    frame_h: u32,
    #[serde(default)]
    keypoints: Vec<FixtureKeypoint>,
    expected: ExpectedParts,
}

#[derive(serde::Deserialize)]
struct FixtureKeypoint {
    id: usize,
    x: f32,
    y: f32,
    confidence: f32,
}

#[derive(serde::Deserialize)]
struct ExpectedParts {
    #[serde(default)]
    head: Option<ExpectedPart>,
    #[serde(default)]
    torso: Option<ExpectedPart>,
}

#[derive(serde::Deserialize)]
struct ExpectedPart {
    #[serde(default)]
    provenance: Option<String>,
    #[serde(default)]
    confidence_min: Option<f32>,
    #[serde(default)]
    x_range: Option<[f32; 2]>,
    #[serde(default)]
    y_range: Option<[f32; 2]>,
}

fn provenance_to_str(p: u8) -> &'static str {
    match p {
        0 => "Measured",
        1 => "Interpolated",
        2 => "InferredFromPrior",
        _ => "Unknown",
    }
}

#[test]
fn body_estimator_validates_against_fixtures() {
    let fixture_dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/body_fixtures");

    let mut fixtures: Vec<Fixture> = Vec::new();
    for entry in std::fs::read_dir(&fixture_dir).expect("fixture dir not found") {
        let path = entry.expect("dir entry").path();
        if path.extension().and_then(|e| e.to_str()) == Some("json") {
            let data = std::fs::read_to_string(&path).expect("read fixture");
            let fixture: Fixture = serde_json::from_str(&data).expect("parse fixture");
            fixtures.push(fixture);
        }
    }
    fixtures.sort_by(|a, b| a.name.cmp(&b.name));
    assert!(
        !fixtures.is_empty(),
        "no fixtures found in {:?}",
        fixture_dir
    );

    for fixture in &fixtures {
        let mut estimators = test_estimators();
        let mut track = make_track(false, 640, 480);
        track.missed_frames = 0;
        track.smoothed_confidence = 0.8;

        for (tick_idx, tick) in fixture.ticks.iter().enumerate() {
            let mut kps = [KeypointWireV1::default(); MAX_KEYPOINTS];
            for kp in &tick.keypoints {
                if kp.id < MAX_KEYPOINTS {
                    kps[kp.id] = KeypointWireV1 {
                        x: kp.x,
                        y: kp.y,
                        confidence: kp.confidence,
                    };
                }
            }
            track.test_set_keypoints(kps);

            let parts = estimators.estimate_all(&mut track, tick.ts_ns, tick.frame_w, tick.frame_h);

            if let Some(ref expected) = tick.expected.head {
                let head = &parts[PartId::Head as usize];
                if let Some(ref prov) = expected.provenance {
                    let actual = provenance_to_str(head.provenance);
                    assert_eq!(
                        actual,
                        prov.as_str(),
                        "[{}] tick {tick_idx}: head provenance expected {prov}, got {actual}",
                        fixture.name
                    );
                }
                if let Some(min_conf) = expected.confidence_min {
                    assert!(
                        head.confidence >= min_conf,
                        "[{}] tick {tick_idx}: head confidence {} < {min_conf}",
                        fixture.name,
                        head.confidence
                    );
                }
                if let Some([xmin, xmax]) = expected.x_range {
                    if let Some((x, _)) = head.point_xy() {
                        assert!(
                            x >= xmin && x <= xmax,
                            "[{}] tick {tick_idx}: head x={x} not in [{xmin}, {xmax}]",
                            fixture.name
                        );
                    }
                }
                if let Some([ymin, ymax]) = expected.y_range {
                    if let Some((_, y)) = head.point_xy() {
                        assert!(
                            y >= ymin && y <= ymax,
                            "[{}] tick {tick_idx}: head y={y} not in [{ymin}, {ymax}]",
                            fixture.name
                        );
                    }
                }
            }

            if let Some(ref expected) = tick.expected.torso {
                let torso = &parts[PartId::Torso as usize];
                if let Some(ref prov) = expected.provenance {
                    let actual = provenance_to_str(torso.provenance);
                    assert_eq!(
                        actual,
                        prov.as_str(),
                        "[{}] tick {tick_idx}: torso provenance expected {prov}, got {actual}",
                        fixture.name
                    );
                }
                if let Some(min_conf) = expected.confidence_min {
                    assert!(
                        torso.confidence >= min_conf,
                        "[{}] tick {tick_idx}: torso confidence {} < {min_conf}",
                        fixture.name,
                        torso.confidence
                    );
                }
            }
        }

        eprintln!("[PASS] {} — {} ticks", fixture.name, fixture.ticks.len());
    }
}
