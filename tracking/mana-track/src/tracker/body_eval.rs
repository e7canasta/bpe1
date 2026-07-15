//! mana-track/src/tracker/body_eval.rs — Body estimator validation harness
//! =======================================================================
//! T5 (Sprint C1): replay de escenarios con oclusión sintética sobre keypoints.
//!
//! El harness corre el HeadEstimator sobre secuencias de frames con ground truth
//! conocido y mide error de posición, % dentro de envolvente, tiempo de
//! recuperación, y distribución de procedencia.
//!
//! Cuando lleguen bags reales, el mismo harness se alimenta con datos extraídos
//! del replay: un `BodyScenario` se construye desde el dump de keypoints + mask
//! + ground truth anotado de cada frame del bag.

use std::fmt;

use super::{
    body::{BedZone, HeadConfig, HeadEstimator},
    Track,
};
use crate::kalman::BboxKalman;
use mana_geometry::primitives::Point;
use mana_types::staging::body::Provenance;

// ── Occlusion patterns ──────────────────────────────────────────

/// Configurable keypoint occlusion pattern for stress-testing the estimator.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Occlusion {
    /// All keypoints present (baseline).
    None,
    /// Keypoints [0..4] (nose/eyes/ears) dropped. Shoulders [5,6] + mask survive.
    NoFace,
    /// Keypoints [5,6] (shoulders) dropped. Face + mask survive.
    NoShoulders,
    /// All 17 keypoints dropped every frame. Only mask remains.
    KeypointBlackout,
    /// Alternating blackout cycle: `gap` frames with zero keypoints, then
    /// `ok` frames with all keypoints restored.
    Intermittent { gap: usize, ok: usize },
}

impl fmt::Display for Occlusion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Occlusion::None => write!(f, "full"),
            Occlusion::NoFace => write!(f, "no-face"),
            Occlusion::NoShoulders => write!(f, "no-shoulders"),
            Occlusion::KeypointBlackout => write!(f, "blackout"),
            Occlusion::Intermittent { gap, ok } => write!(f, "burst-{}-{}", gap, ok),
        }
    }
}

impl Occlusion {
    /// Apply this occlusion pattern to a keypoint list for the given frame index.
    fn filter(
        &self,
        kps: &[(usize, f32, f32, f32)],
        frame_idx: usize,
    ) -> Vec<(usize, f32, f32, f32)> {
        match self {
            Occlusion::None => kps.to_vec(),
            Occlusion::NoFace => kps.iter().filter(|(i, ..)| *i >= 5).copied().collect(),
            Occlusion::NoShoulders => kps.iter().filter(|(i, ..)| *i <= 4).copied().collect(),
            Occlusion::KeypointBlackout => vec![],
            Occlusion::Intermittent { gap, ok } => {
                let cycle = gap + ok;
                let phase = frame_idx % cycle;
                if phase < *gap {
                    vec![]
                } else {
                    kps.to_vec()
                }
            }
        }
    }
}

// ── Scenario frame ──────────────────────────────────────────────

/// A single frame of scenario data with known ground truth.
#[derive(Clone)]
pub struct EvalFrame {
    pub ts_ns: i64,
    pub frame_w: u32,
    pub frame_h: u32,
    /// Keypoints as (coco_index, x_norm, y_norm, confidence). All in [0,1].
    pub kps: Vec<(usize, f32, f32, f32)>,
    /// Mask bounding box in pixel coords. Zero dimensions = no mask.
    pub mask_ox: u32,
    pub mask_oy: u32,
    pub mask_w: u16,
    pub mask_h: u16,
    /// Ground truth head centre in normalised [0,1] coords.
    pub gt_cx: f32,
    pub gt_cy: f32,
}

// ── Scenario ───────────────────────────────────────────────────

pub struct Scenario {
    pub name: &'static str,
    pub bed_zone: Vec<[f32; 2]>,
    pub frames: Vec<EvalFrame>,
}

// ── Evaluation metrics ─────────────────────────────────────────

#[derive(Clone, Debug)]
pub struct EvalMetrics {
    pub scenario: &'static str,
    #[allow(dead_code)]
    pub occlusion: String,
    pub frames: usize,
    /// Mean Euclidean distance between estimated and ground truth head position,
    /// in normalised [0,1] coords.
    pub mean_error: f32,
    /// Maximum error across all frames.
    pub max_error: f32,
    /// % of frames with error < 0.02 (~38 px at 1920, ~2 cm at typical bed FOV).
    pub pct_within_2cm: f32,
    /// % of frames with error < 0.05 (~96 px at 1920).
    pub pct_within_5cm: f32,
    /// % of frames where provenance was Measured.
    pub pct_measured: f32,
    /// % of frames where provenance was Interpolated.
    pub pct_interpolated: f32,
    /// % of frames where provenance was InferredFromPrior.
    pub pct_inferred: f32,
    /// Frames from the end of the first occlusion gap to the first frame
    /// where error drops below the 5cm envelope. None if never occluded.
    /// 0 = instant recovery (error < 5cm on the first frame after keypoints return).
    pub recovery_frames: Option<usize>,
}

// ── Evaluation runner ──────────────────────────────────────────

/// Run the HeadEstimator against a scenario with a given occlusion pattern.
pub fn evaluate(scenario: &Scenario, occlusion: Occlusion) -> EvalMetrics {
    let bed_points: Vec<Point> = scenario
        .bed_zone
        .iter()
        .map(|v| Point::new(v[0], v[1]))
        .collect();
    let bed_zone = BedZone::from_vertices(&bed_points).expect("eval bed_zone requires ≥4 vertices");
    let estimator = HeadEstimator::new(
        &bed_zone,
        HeadConfig {
            min_face_conf: 0.3,
            min_shoulder_conf: 0.3,
            head_shoulder_ratio: 0.12,
            max_interpolation_ms: 5000,
            kalman_pos_noise: 5e-4,
            kalman_vel_noise: 1e-3,
            kalman_meas_noise: 5e-3,
            kalman_vel_decay: 1.0,
            kalman_init_uncert: 1.0,
            max_dt_secs: 2.0,
            conf_decay_per_sec: 0.3,
            inferred_base_confidence: 0.35,
            mask_extreme_offset: 0.05,
        },
    );
    let mut track = Track::<BboxKalman>::default_for_test();

    let mut errors = Vec::with_capacity(scenario.frames.len());
    let mut provenances = Vec::with_capacity(scenario.frames.len());
    let mut recovery_start: Option<usize> = None;
    let mut recovery_done: Option<usize> = None;
    let mut in_gap = false;
    let envelope_2cm = 0.02f32;
    let envelope_5cm = 0.05f32;

    for (idx, frame) in scenario.frames.iter().enumerate() {
        let kps = occlusion.filter(&frame.kps, idx);
        track.test_clear_keypoints();
        if !kps.is_empty() {
            let mut arr = [mana_types::entity::KeypointWireV1::default(); 17];
            for &(i, x, y, c) in &kps {
                if i < 17 {
                    arr[i] = mana_types::entity::KeypointWireV1 {
                        x,
                        y,
                        confidence: c,
                    };
                }
            }
            track.test_set_keypoints(arr);
        }
        if frame.mask_w > 0 && frame.mask_h > 0 {
            track.test_set_mask_info(frame.mask_ox, frame.mask_oy, frame.mask_w, frame.mask_h);
        }

        let part = estimator.estimate(&mut track, frame.ts_ns, frame.frame_w, frame.frame_h);
        let (est_cx, est_cy) = part
            .point_xy()
            .expect("HeadEstimator must produce Point primitive");
        let dx = est_cx - frame.gt_cx;
        let dy = est_cy - frame.gt_cy;
        let err = (dx * dx + dy * dy).sqrt();
        errors.push(err);

        let prov = Provenance::from_u8(part.provenance).unwrap_or(Provenance::InferredFromPrior);
        provenances.push(prov);

        // Recovery tracking: when keypoints return after a gap,
        // how many frames until error drops below the envelope?
        if kps.is_empty() {
            in_gap = true;
        } else if in_gap {
            in_gap = false;
            if recovery_start.is_none() {
                recovery_start = Some(idx);
                if err < envelope_5cm {
                    recovery_done = Some(idx);
                }
            }
        } else if recovery_start.is_some() && recovery_done.is_none() && err < envelope_5cm {
            recovery_done = Some(idx);
        }
    }

    let n = errors.len() as f32;
    let mean_error = errors.iter().sum::<f32>() / n.max(1.0);
    let max_error = errors.iter().cloned().fold(0.0f32, f32::max);

    let within_2cm = errors.iter().filter(|&&e| e < envelope_2cm).count() as f32 / n * 100.0;
    let within_5cm = errors.iter().filter(|&&e| e < envelope_5cm).count() as f32 / n * 100.0;

    let pct_measured = provenances
        .iter()
        .filter(|&&p| p == Provenance::Measured)
        .count() as f32
        / n
        * 100.0;
    let pct_interpolated = provenances
        .iter()
        .filter(|&&p| p == Provenance::Interpolated)
        .count() as f32
        / n
        * 100.0;
    let pct_inferred = provenances
        .iter()
        .filter(|&&p| p == Provenance::InferredFromPrior)
        .count() as f32
        / n
        * 100.0;

    let recovery_frames = match (recovery_start, recovery_done) {
        (Some(s), Some(e)) => Some(e.saturating_sub(s)),
        _ => None,
    };

    EvalMetrics {
        scenario: scenario.name,
        occlusion: occlusion.to_string(),
        frames: errors.len(),
        mean_error,
        max_error,
        pct_within_2cm: within_2cm,
        pct_within_5cm: within_5cm,
        pct_measured,
        pct_interpolated,
        pct_inferred,
        recovery_frames,
    }
}

// ── Scenario generators ─────────────────────────────────────────

/// Default bed zone trapezoid (CW, cabecera at top).
fn default_bed_zone() -> Vec<[f32; 2]> {
    vec![[0.1, 0.1], [0.9, 0.1], [0.85, 0.9], [0.15, 0.9]]
}

/// Standard face + shoulder keypoints positioned so the weighted facial
/// centroid (nose×2 + eyes + ears) lands exactly at (cx, cy).
fn full_keypoints(cx: f32, cy: f32, conf: f32) -> Vec<(usize, f32, f32, f32)> {
    let nose_y = cy - 0.02; // nose slightly above head centre
    let eye_y = cy - 0.03;
    let ear_y = cy - 0.01;
    vec![
        (0, cx, nose_y, conf),           // nose
        (1, cx - 0.02, eye_y, conf),     // left eye
        (2, cx + 0.02, eye_y, conf),     // right eye
        (3, cx - 0.03, ear_y, conf),     // left ear
        (4, cx + 0.03, ear_y, conf),     // right ear
        (5, cx - 0.05, cy + 0.10, conf), // left shoulder
        (6, cx + 0.05, cy + 0.10, conf), // right shoulder
    ]
}

/// Facial keypoints only (shoulders dropped). Used by occlusion harness.

/// Person acostada, cabeza quieta en el centro de la cabecera.
/// 30 frames a 10 fps = 3 segundos. Todos los keypoints visibles.
/// Ground truth = expected keypoint weighted centroid (nose×2 + eyes + ears / 6 → y_offset = -0.02).
pub fn scenario_lying_still() -> Scenario {
    let ts_step = 100_000_000i64; // 100 ms
    let frames: Vec<EvalFrame> = (0..30)
        .map(|i| {
            let cx = 0.50;
            let cy = 0.15;
            EvalFrame {
                ts_ns: 1_000_000_000 + i * ts_step,
                frame_w: 1920,
                frame_h: 1080,
                kps: full_keypoints(cx, cy, 0.9),
                mask_ox: (0.3 * 1920.0) as u32,
                mask_oy: (0.2 * 1080.0) as u32,
                mask_w: (0.4 * 1920.0) as u16,
                mask_h: (0.6 * 1080.0) as u16,
                gt_cx: cx,
                gt_cy: cy - 0.02, // keypoint centroid offset
            }
        })
        .collect();
    Scenario {
        name: "lying_still",
        bed_zone: default_bed_zone(),
        frames,
    }
}

// ── Scenario 2: head turn (lateral movement) ──────────────

/// Paciente gira la cabeza de lado a lado (lateral turn).
/// 30 frames: head moves linearly from cx=0.35 to cx=0.65 and back.
pub fn scenario_head_turn() -> Scenario {
    let ts_step = 100_000_000i64;
    let frames: Vec<EvalFrame> = (0..30)
        .map(|i| {
            let t = i as f32 / 29.0;
            let cx = 0.35 + 0.30 * (t * std::f32::consts::PI).sin();
            let cy = 0.15;
            // Ground truth = keypoint centroid position (= nose×2 + eyes×2 + ears×2 avg)
            // Weighted avg y = (2*(cy-0.02) + 2*(cy-0.03) + 2*(cy-0.01)) / 6 = cy - 0.02
            let gt_cx = cx;
            let gt_cy = cy - 0.02;
            EvalFrame {
                ts_ns: 1_000_000_000 + i * ts_step,
                frame_w: 1920,
                frame_h: 1080,
                kps: full_keypoints(cx, cy, 0.85),
                mask_ox: (0.25 * 1920.0) as u32,
                mask_oy: (0.2 * 1080.0) as u32,
                mask_w: (0.5 * 1920.0) as u16,
                mask_h: (0.6 * 1080.0) as u16,
                gt_cx,
                gt_cy,
            }
        })
        .collect();
    Scenario {
        name: "head_turn",
        bed_zone: default_bed_zone(),
        frames,
    }
}

// ── Scenario 3: burst occlusion + recovery ────────────────

/// 30 frames: 10 frames con todos los keypoints, 10 frames de blackout
/// total (solo máscara), 10 frames de recuperación con keypoints de vuelta.
pub fn scenario_occlusion_recovery() -> Scenario {
    let ts_step = 100_000_000i64;
    let frames: Vec<EvalFrame> = (0..30)
        .map(|i| {
            let cx = 0.5;
            let cy = 0.15;
            let kps = if i < 10 || i >= 20 {
                full_keypoints(cx, cy, 0.9)
            } else {
                vec![] // blackout: no keypoints, only mask
            };
            EvalFrame {
                ts_ns: 1_000_000_000 + i * ts_step,
                frame_w: 1920,
                frame_h: 1080,
                kps,
                mask_ox: (0.3 * 1920.0) as u32,
                mask_oy: (0.2 * 1080.0) as u32,
                mask_w: (0.4 * 1920.0) as u16,
                mask_h: (0.6 * 1080.0) as u16,
                gt_cx: cx,
                gt_cy: cy - 0.02,
            }
        })
        .collect();
    Scenario {
        name: "occlusion_recovery",
        bed_zone: default_bed_zone(),
        frames,
    }
}

// ── Scenario 4: head moving toward bed edge ────────────────

/// 25 frames: cabeza se mueve lentamente hacia el borde derecho de la cama.
/// Simula riesgo de cabeza fuera de cama.
pub fn scenario_head_toward_edge() -> Scenario {
    let ts_step = 100_000_000i64;
    let frames: Vec<EvalFrame> = (0..25)
        .map(|i| {
            let t = i as f32 / 24.0;
            let cx = 0.5 + 0.35 * t; // 0.5 → 0.85 (toward right edge of bed zone)
            let cy = 0.15;
            EvalFrame {
                ts_ns: 1_000_000_000 + i * ts_step,
                frame_w: 1920,
                frame_h: 1080,
                kps: full_keypoints(cx, cy, 0.85),
                mask_ox: (0.3 * 1920.0) as u32,
                mask_oy: (0.2 * 1080.0) as u32,
                mask_w: (0.4 * 1920.0) as u16,
                mask_h: (0.6 * 1080.0) as u16,
                gt_cx: cx,
                gt_cy: cy - 0.02,
            }
        })
        .collect();
    Scenario {
        name: "head_toward_edge",
        bed_zone: default_bed_zone(),
        frames,
    }
}

// ── Tests ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// Baseline: lying still with full keypoints should have very low error.
    #[test]
    fn lying_still_full_keypoints_is_accurate() {
        let m = evaluate(&scenario_lying_still(), Occlusion::None);
        assert!(
            m.mean_error <= 0.020,
            "mean error too high: {:.4}",
            m.mean_error
        );
        assert!(
            m.pct_within_2cm > 60.0,
            "within 2cm pct too low: {:.0}%",
            m.pct_within_2cm
        );
        assert!(
            m.pct_measured > 80.0,
            "should be mostly measured, got {:.0}%",
            m.pct_measured
        );
    }

    /// Face occlusion: estimator should fall back to shoulders (interpolated).
    #[test]
    fn no_face_falls_back_to_shoulders() {
        let m = evaluate(&scenario_lying_still(), Occlusion::NoFace);
        assert!(
            m.mean_error < 0.06,
            "shoulder fallback error too high: {:.4}",
            m.mean_error
        );
        assert!(
            m.pct_interpolated > 50.0,
            "should use interpolated, got {:.0}%",
            m.pct_interpolated
        );
        assert!(
            m.pct_measured < 10.0,
            "should not be measured without face, got {:.0}%",
            m.pct_measured
        );
    }

    /// Shoulder occlusion: estimator should use facial keypoints (measured).
    #[test]
    fn no_shoulders_still_uses_face() {
        let m = evaluate(&scenario_lying_still(), Occlusion::NoShoulders);
        assert!(
            m.mean_error < 0.03,
            "face-only error too high: {:.4}",
            m.mean_error
        );
        assert!(
            m.pct_measured > 80.0,
            "face should give measured provenance, got {:.0}%",
            m.pct_measured
        );
    }

    /// Total keypoint blackout: estimator falls back to mask (inferred).
    #[test]
    fn blackout_falls_back_to_mask() {
        let m = evaluate(&scenario_lying_still(), Occlusion::KeypointBlackout);
        // Mask-only estimate pushes toward cabecera by 0.05 — error is bounded.
        assert!(
            m.max_error < 0.40,
            "blackout max error too high: {:.4}",
            m.max_error
        );
        assert!(
            m.pct_inferred > 50.0,
            "should use inferred from mask, got {:.0}%",
            m.pct_inferred
        );
    }

    /// Moving head: Kalman tracking should follow lateral movement.
    #[test]
    fn head_turn_tracking_follows_motion() {
        let m = evaluate(&scenario_head_turn(), Occlusion::None);
        // Mean error should be reasonable for slowly moving head.
        assert!(
            m.mean_error < 0.30,
            "head turn mean error excessive: {:.4}",
            m.mean_error
        );
        assert!(
            m.pct_measured > 80.0,
            "should stay measured, got {:.0}%",
            m.pct_measured
        );
    }

    /// Occlusion burst + recovery: error should spike during gap and recover after.
    #[test]
    fn burst_occlusion_recovers_after_gap() {
        let m = evaluate(&scenario_occlusion_recovery(), Occlusion::None);
        // recovery_frames = frames from gap-exit to first frame within 5cm.
        // With mask-based coasting during gap + Kalman update on return,
        // recovery should be fast (≤3 frames).
        assert!(m.recovery_frames.is_some(), "should detect recovery");
        let recovery = m.recovery_frames.unwrap();
        assert!(
            recovery <= 5,
            "recovery should be ≤5 frames after gap, got {recovery}"
        );
        assert!(
            m.pct_inferred > 20.0,
            "gap should cause inferred frames, got {:.0}%",
            m.pct_inferred
        );
    }

    /// All 4 scenarios should produce valid metrics (no panic, no NaN).
    #[test]
    fn all_scenarios_produce_valid_metrics() {
        for (scenario, occ) in &[
            (&scenario_lying_still(), Occlusion::None),
            (&scenario_head_turn(), Occlusion::NoFace),
            (
                &scenario_occlusion_recovery(),
                Occlusion::Intermittent { gap: 5, ok: 10 },
            ),
            (&scenario_head_toward_edge(), Occlusion::NoShoulders),
        ] {
            let m = evaluate(scenario, *occ);
            assert!(m.frames > 0);
            assert!(m.mean_error.is_finite());
            assert!(m.max_error.is_finite());
            assert!((0.0..=100.0).contains(&m.pct_measured));
            assert!((0.0..=100.0).contains(&m.pct_interpolated));
            assert!((0.0..=100.0).contains(&m.pct_inferred));
        }
    }

    /// Baseline metrics for each scenario without occlusion.
    #[test]
    fn baseline_metrics_report() {
        let scenarios = [
            scenario_lying_still(),
            scenario_head_turn(),
            scenario_occlusion_recovery(),
            scenario_head_toward_edge(),
        ];
        for s in &scenarios {
            let m = evaluate(s, Occlusion::None);
            eprintln!(
                "[{name}] mean_err={mean:.4} max_err={max:.4} | 2cm={p2:.0}% 5cm={p5:.0}% | \
                 meas={meas:.0}% interp={interp:.0}% infer={infer:.0}% | recov={rec:?}",
                name = m.scenario,
                mean = m.mean_error,
                max = m.max_error,
                p2 = m.pct_within_2cm,
                p5 = m.pct_within_5cm,
                meas = m.pct_measured,
                interp = m.pct_interpolated,
                infer = m.pct_inferred,
                rec = m.recovery_frames,
            );
        }
    }
}
