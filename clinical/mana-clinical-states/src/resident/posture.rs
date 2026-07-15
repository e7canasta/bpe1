//! PostureClassification — COCO keypoint geometry + bbox heuristic.
//!
//! Extracted from [`super::ResidentActivity`] to keep the FSM focused on
//! state transitions rather than computer vision heuristics.

use crate::{BBox, Keypoint, Posture};

// ── COCO 17-keypoint indices (model ABI — fixed by the pose model, NOT policy) ──

const KP_NOSE: usize = 0;
const KP_LEFT_SHOULDER: usize = 5;
const KP_RIGHT_SHOULDER: usize = 6;
const KP_LEFT_HIP: usize = 11;
const KP_RIGHT_HIP: usize = 12;
const KP_LEFT_KNEE: usize = 13;
const KP_RIGHT_KNEE: usize = 14;

// ── Posture thresholds (POLICY — per-deployment, ADR-R2-003) ─────────
//
// These decide *what counts as* each posture and depend on camera angle, bed,
// and patient. They belong to deployment policy, not code: the pose-detector
// threads them from its `[posture]` TOML section (`classify_posture_with`).
// `Default` reproduces the previously-hardcoded values so behaviour is preserved
// when a config omits `[posture]`.

/// Per-deployment posture classification thresholds. All distances in stream
/// pixels; ratios are dimensionless. Owned by the pose-detector's TOML policy.
#[derive(Debug, Clone, Copy)]
pub struct PostureThresholds {
    /// Bbox height/width ratio above which → standing (default 1.5).
    pub standing_ratio: f32,
    /// Bbox width/height ratio above which → lying (default 1.2).
    pub lying_ratio: f32,
    /// Minimum keypoint confidence to trust a position (default 0.3).
    pub kp_min_confidence: f32,
    /// Torso height (shoulder→hip px) below which → lying (default 50).
    pub lying_torso_px: f32,
    /// Nose-above-hips offset for standing; negative = nose above hips (default -40).
    pub standing_nose_above_hips_px: f32,
    /// Max torso height for sitting — compressed torso (default 120).
    pub sitting_torso_max_px: f32,
    /// Nose-to-hip threshold for sitting; nose near/below hips (default -30).
    pub sitting_nose_hip_threshold_px: f32,
    /// Hip-knee proximity for crouching — hunched posture (default 50).
    pub crouching_hip_knee_proximity_px: f32,
}

impl Default for PostureThresholds {
    fn default() -> Self {
        Self {
            standing_ratio: 1.5,
            lying_ratio: 1.2,
            kp_min_confidence: 0.3,
            lying_torso_px: 50.0,
            standing_nose_above_hips_px: -40.0,
            sitting_torso_max_px: 120.0,
            sitting_nose_hip_threshold_px: -30.0,
            crouching_hip_knee_proximity_px: 50.0,
        }
    }
}

// ── Public API ───────────────────────────────────────────────────

/// Classify posture with the **default** thresholds. Thin wrapper over
/// [`classify_posture_with`] for callers that don't tune posture policy
/// (the scene-mode HSM adapter, tests). The pose-detector uses the `_with`
/// variant with its TOML-configured thresholds (ADR-R2-003).
pub fn classify_posture(bbox: Option<&BBox>, keypoints: &[Vec<Keypoint>]) -> Posture {
    classify_posture_with(bbox, keypoints, &PostureThresholds::default())
}

/// Classify posture from keypoints when available, falling back to
/// bounding-box aspect ratio. Thresholds are **policy** (per-deployment).
///
/// When `keypoints` is non-empty, the first person's keypoints are used
/// for geometry-based classification (COCO 17-keypoint skeleton).
/// Otherwise falls back to the bounding-box heuristic.
pub fn classify_posture_with(
    bbox: Option<&BBox>,
    keypoints: &[Vec<Keypoint>],
    t: &PostureThresholds,
) -> Posture {
    let b = match bbox {
        Some(b) => b,
        None => return Posture::OutOfView,
    };

    if let Some(kpts) = keypoints.first() {
        if kpts.len() >= 17 {
            return classify_from_keypoints(kpts, t);
        }
    }

    let w = b.w as f32;
    let h = b.h as f32;

    if h > w * t.standing_ratio {
        Posture::Standing
    } else if w > h * t.lying_ratio {
        Posture::Lying
    } else {
        Posture::Sitting
    }
}

// ── Keypoint-based classification ───────────────────────────────

fn classify_from_keypoints(kpts: &[Keypoint], t: &PostureThresholds) -> Posture {
    let nose = &kpts[KP_NOSE];
    let lshoulder = &kpts[KP_LEFT_SHOULDER];
    let rshoulder = &kpts[KP_RIGHT_SHOULDER];
    let lhip = &kpts[KP_LEFT_HIP];
    let rhip = &kpts[KP_RIGHT_HIP];
    let lknee = &kpts[KP_LEFT_KNEE];
    let rknee = &kpts[KP_RIGHT_KNEE];

    let min_conf = t.kp_min_confidence;
    let shoulder_avg_y = avg_y_pair(lshoulder, rshoulder, min_conf);
    let hip_avg_y = avg_y_pair(lhip, rhip, min_conf);
    let knee_avg_y = avg_y_pair(lknee, rknee, min_conf);

    let (Some(sh_y), Some(hip_y)) = (shoulder_avg_y, hip_avg_y) else {
        if nose.conf < min_conf {
            return Posture::Standing;
        }
        let hip_estimate = hip_avg_y.unwrap_or(nose.y + 100.0);
        if (nose.y - hip_estimate).abs() < (-t.standing_nose_above_hips_px) {
            return Posture::Sitting;
        }
        return Posture::Standing;
    };

    let torso_height = (sh_y - hip_y).abs();
    let nose_to_hip = nose.y - hip_y;

    if torso_height < t.lying_torso_px {
        return Posture::Lying;
    }

    if nose_to_hip < t.standing_nose_above_hips_px && nose.conf >= min_conf {
        return Posture::Standing;
    }

    if let Some(knee_y) = knee_avg_y {
        if (hip_y - knee_y).abs() < t.crouching_hip_knee_proximity_px
            && nose_to_hip > t.sitting_nose_hip_threshold_px
        {
            return Posture::Crouching;
        }
    }

    if nose_to_hip >= t.sitting_nose_hip_threshold_px || torso_height < t.sitting_torso_max_px {
        return Posture::Sitting;
    }

    Posture::Standing
}

/// Average y-coordinate of a keypoint pair (left + right) when both have
/// confidence >= `min_conf`. Returns `None` otherwise.
fn avg_y_pair(left: &Keypoint, right: &Keypoint, min_conf: f32) -> Option<f32> {
    if left.conf >= min_conf && right.conf >= min_conf {
        Some(f32::midpoint(left.y, right.y))
    } else {
        None
    }
}

// ── Tests ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Keypoint;

    fn kp(x: f32, y: f32, conf: f32) -> Keypoint {
        Keypoint { x, y, conf }
    }

    fn standing_kps() -> Vec<Keypoint> {
        let mut kps = vec![kp(320.0, 100.0, 1.0); 17];
        kps[KP_LEFT_SHOULDER] = kp(280.0, 300.0, 1.0);
        kps[KP_RIGHT_SHOULDER] = kp(360.0, 300.0, 1.0);
        kps[KP_LEFT_HIP] = kp(280.0, 600.0, 1.0);
        kps[KP_RIGHT_HIP] = kp(360.0, 600.0, 1.0);
        kps[KP_LEFT_KNEE] = kp(280.0, 900.0, 1.0);
        kps[KP_RIGHT_KNEE] = kp(360.0, 900.0, 1.0);
        kps
    }

    fn lying_kps() -> Vec<Keypoint> {
        let mut kps = vec![kp(320.0, 490.0, 1.0); 17];
        kps[KP_LEFT_SHOULDER] = kp(200.0, 490.0, 1.0);
        kps[KP_RIGHT_SHOULDER] = kp(440.0, 490.0, 1.0);
        kps[KP_LEFT_HIP] = kp(200.0, 510.0, 1.0);
        kps[KP_RIGHT_HIP] = kp(440.0, 510.0, 1.0);
        kps[KP_LEFT_KNEE] = kp(200.0, 520.0, 1.0);
        kps[KP_RIGHT_KNEE] = kp(440.0, 520.0, 1.0);
        kps
    }

    #[test]
    fn classify_standing_from_tall_bbox() {
        let bbox = BBox {
            x: 100,
            y: 50,
            w: 80,
            h: 250,
            conf: 0.9,
        };
        assert_eq!(classify_posture(Some(&bbox), &[]), Posture::Standing);
    }

    #[test]
    fn classify_lying_from_wide_bbox() {
        let bbox = BBox {
            x: 100,
            y: 400,
            w: 300,
            h: 80,
            conf: 0.9,
        };
        assert_eq!(classify_posture(Some(&bbox), &[]), Posture::Lying);
    }

    #[test]
    fn classify_sitting_from_square_bbox() {
        let bbox = BBox {
            x: 100,
            y: 300,
            w: 150,
            h: 180,
            conf: 0.9,
        };
        assert_eq!(classify_posture(Some(&bbox), &[]), Posture::Sitting);
    }

    #[test]
    fn classify_out_of_view_when_no_bbox() {
        assert_eq!(classify_posture(None, &[]), Posture::OutOfView);
    }

    #[test]
    fn keypoints_standing() {
        let bbox = BBox {
            x: 100,
            y: 100,
            w: 80,
            h: 250,
            conf: 0.9,
        };
        let kps = standing_kps();
        assert_eq!(classify_posture(Some(&bbox), &[kps]), Posture::Standing);
    }

    #[test]
    fn keypoints_lying() {
        let bbox = BBox {
            x: 100,
            y: 400,
            w: 300,
            h: 80,
            conf: 0.9,
        };
        let kps = lying_kps();
        assert_eq!(classify_posture(Some(&bbox), &[kps]), Posture::Lying);
    }
}
