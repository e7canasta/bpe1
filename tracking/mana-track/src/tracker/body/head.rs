//! mana-track/src/tracker/body/head.rs — HeadEstimator (C1)
//!
//! Three-tier estimation for the head part:
//!   Tier 1: facial keypoints (nose, eyes, ears) → Measured
//!   Tier 2: shoulder extrapolation → Interpolated
//!   Tier 3: mask extreme + bed zone prior → InferredFromPrior
//!   Coast:  Kalman prediction without new measurement  → InferredFromPrior
//!
//! Provenance asymmetry: only Measured can confirm safety.
//! Interpolated and InferredFromPrior can only escalate alerts.

use mana_types::entity::KeypointWireV1;
use mana_types::staging::body::{BodyPartV1, PartId, Provenance};

use super::super::Track;
use super::bed_zone::BedZone;
use super::{compute_dt, decayed_confidence, HEAD_H, HEAD_W};
use crate::kalman::KalmanFilter;

pub(crate) const KP_NOSE: usize = 0;
pub(crate) const KP_LEFT_EYE: usize = 1;
pub(crate) const KP_RIGHT_EYE: usize = 2;
const KP_LEFT_EAR: usize = 3;
const KP_RIGHT_EAR: usize = 4;
pub(crate) const KP_LEFT_SHOULDER: usize = 5;
pub(crate) const KP_RIGHT_SHOULDER: usize = 6;

const FACIAL_KP: [usize; 5] = [
    KP_NOSE,
    KP_LEFT_EYE,
    KP_RIGHT_EYE,
    KP_LEFT_EAR,
    KP_RIGHT_EAR,
];
const SHOULDER_KP: [usize; 2] = [KP_LEFT_SHOULDER, KP_RIGHT_SHOULDER];

#[derive(Debug, Clone)]
pub struct HeadConfig {
    pub min_face_conf: f32,
    pub min_shoulder_conf: f32,
    pub head_shoulder_ratio: f32,
    pub max_interpolation_ms: u32,
    pub kalman_pos_noise: f32,
    pub kalman_vel_noise: f32,
    pub kalman_meas_noise: f32,
    pub kalman_vel_decay: f32,
    pub kalman_init_uncert: f32,
    pub max_dt_secs: f32,
    pub conf_decay_per_sec: f32,
    pub inferred_base_confidence: f32,
    /// Fraction of frame dimension to offset from mask center toward the
    /// headboard when falling back to mask-extreme (tier 3). 0.05 means
    /// 5 % of the frame diagonal — ~54 px at 1080p, ~108 px at 4K.
    pub mask_extreme_offset: f32,
}

#[derive(Debug, Clone)]
pub struct HeadEstimator {
    bed_zone: BedZone,
    config: HeadConfig,
}

impl HeadEstimator {
    pub fn new(bed_zone: &BedZone, config: HeadConfig) -> Self {
        Self {
            bed_zone: bed_zone.clone(),
            config,
        }
    }

    // Track is pub(self) in the parent module. The method's pub(crate)
    // visibility is wider, which is by design: body submodules inherit
    // access to Track via Rust's module tree.
    #[allow(private_interfaces)]
    pub(crate) fn estimate<K: KalmanFilter>(
        &self,
        track: &mut Track<K>,
        ts_ns: i64,
        frame_w: u32,
        frame_h: u32,
    ) -> BodyPartV1 {
        let head_pos: Option<(f32, f32, Provenance)> = self
            .try_facial_keypoints(track)
            .or_else(|| self.try_shoulder_hombros(track))
            .or_else(|| self.try_mask_extreme(track, frame_w, frame_h));

        if let Some((x, y, prov)) = head_pos {
            self.update_head_kalman(track, x, y, ts_ns);
            track.head_provenance = prov.to_u8();
            track.head_base_confidence = self.compute_base_confidence(track, prov);
            if prov == Provenance::Measured {
                track.head_last_measurement_ns = ts_ns;
            }
            let age_ms = if prov == Provenance::Measured {
                0
            } else {
                track.head_age_ms(ts_ns)
            };
            let confidence = if prov == Provenance::Measured {
                track.head_base_confidence
            } else {
                decayed_confidence(
                    track.head_base_confidence,
                    age_ms,
                    self.config.max_interpolation_ms,
                    self.config.conf_decay_per_sec,
                )
            };
            BodyPartV1::with_point(
                PartId::Head,
                track.head_cx(),
                track.head_cy(),
                prov,
                confidence,
                age_ms,
            )
        } else {
            self.coast_head(track, ts_ns);
            let age = track.head_age_ms(ts_ns);
            let conf = decayed_confidence(
                track.head_base_confidence,
                age,
                self.config.max_interpolation_ms,
                self.config.conf_decay_per_sec,
            );
            BodyPartV1::with_point(
                PartId::Head,
                track.head_cx(),
                track.head_cy(),
                Provenance::InferredFromPrior,
                conf,
                age,
            )
        }
    }

    // ── Tier 1: facial keypoints ──────────────────────────────

    fn try_facial_keypoints<K: KalmanFilter>(
        &self,
        track: &Track<K>,
    ) -> Option<(f32, f32, Provenance)> {
        let keys = track.keypoints();
        let mut sum_x = 0.0f32;
        let mut sum_y = 0.0f32;
        let mut count = 0u32;
        for &i in &FACIAL_KP {
            if i >= keys.len() {
                continue;
            }
            let k = keys[i];
            if k.confidence >= self.config.min_face_conf
                && k.confidence > 0.0
                && k.x.is_finite()
                && k.y.is_finite()
            {
                let w = if i == KP_NOSE { 2.0f32 } else { 1.0f32 };
                sum_x += k.x * w;
                sum_y += k.y * w;
                count += 1;
            }
        }
        if count == 0 {
            return None;
        }
        let total_w = if Self::has_nose(keys, self.config.min_face_conf) {
            (count as f32) + 1.0
        } else {
            count as f32
        };
        Some((sum_x / total_w, sum_y / total_w, Provenance::Measured))
    }

    fn has_nose(keys: &[KeypointWireV1], min_face_conf: f32) -> bool {
        KP_NOSE < keys.len()
            && keys[KP_NOSE].confidence >= min_face_conf
            && keys[KP_NOSE].confidence > 0.0
    }

    fn compute_base_confidence<K: KalmanFilter>(&self, track: &Track<K>, prov: Provenance) -> f32 {
        match prov {
            Provenance::Measured => self.face_confidence(track),
            Provenance::Interpolated => self.shoulder_confidence(track),
            Provenance::InferredFromPrior => self.config.inferred_base_confidence,
        }
    }

    fn face_confidence<K: KalmanFilter>(&self, track: &Track<K>) -> f32 {
        let keys = track.keypoints();
        let mut sum = 0.0f32;
        let mut count = 0u32;
        for &i in &FACIAL_KP {
            if i < keys.len()
                && keys[i].confidence >= self.config.min_face_conf
                && keys[i].confidence.is_finite()
            {
                sum += keys[i].confidence;
                count += 1;
            }
        }
        if count == 0 {
            0.0
        } else {
            (sum / count as f32).clamp(0.0, 1.0)
        }
    }

    fn shoulder_confidence<K: KalmanFilter>(&self, track: &Track<K>) -> f32 {
        let keys = track.keypoints();
        let ls = SHOULDER_KP[0];
        let rs = SHOULDER_KP[1];
        if ls < keys.len()
            && rs < keys.len()
            && keys[ls].confidence.is_finite()
            && keys[rs].confidence.is_finite()
        {
            ((keys[ls].confidence + keys[rs].confidence) * 0.5).clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    // ── Tier 2: shoulder extrapolation ────────────────────────

    fn try_shoulder_hombros<K: KalmanFilter>(
        &self,
        track: &Track<K>,
    ) -> Option<(f32, f32, Provenance)> {
        let keys = track.keypoints();
        let ls = SHOULDER_KP[0];
        let rs = SHOULDER_KP[1];
        if ls >= keys.len() || rs >= keys.len() {
            return None;
        }
        let left = keys[ls];
        let right = keys[rs];
        if left.confidence < self.config.min_shoulder_conf
            || right.confidence < self.config.min_shoulder_conf
            || !left.x.is_finite()
            || !left.y.is_finite()
            || !right.x.is_finite()
            || !right.y.is_finite()
        {
            return None;
        }
        let shoulder_y = (left.y + right.y) * 0.5;
        let (hd_dx, hd_dy) = self.bed_zone.toward_headboard();
        let head_x = (left.x + right.x) * 0.5 + hd_dx * self.config.head_shoulder_ratio;
        let head_y = shoulder_y + hd_dy * self.config.head_shoulder_ratio;
        Some((head_x, head_y, Provenance::Interpolated))
    }

    // ── Tier 3: mask extreme + bed prior ──────────────────────

    fn try_mask_extreme<K: KalmanFilter>(
        &self,
        track: &Track<K>,
        frame_w: u32,
        frame_h: u32,
    ) -> Option<(f32, f32, Provenance)> {
        if frame_w == 0 || frame_h == 0 {
            return None;
        }
        let mask_info = track.mask_info()?;
        let norm_x = (mask_info.offset_x as f32 + mask_info.width as f32 * 0.5) / frame_w as f32;
        let norm_y = (mask_info.offset_y as f32 + mask_info.height as f32 * 0.5) / frame_h as f32;
        let (dir_x, dir_y) = self.bed_zone.toward_headboard();
        let extreme_x = norm_x + dir_x * self.config.mask_extreme_offset;
        let extreme_y = norm_y + dir_y * self.config.mask_extreme_offset;
        let (cx, cy) = self.bed_zone.clamp(extreme_x, extreme_y);
        Some((cx, cy, Provenance::InferredFromPrior))
    }

    // ── Kalman helpers ────────────────────────────────────────

    fn update_head_kalman<K: KalmanFilter>(
        &self,
        track: &mut Track<K>,
        x: f32,
        y: f32,
        ts_ns: i64,
    ) {
        let dt = if track.head_kalman.is_some() {
            compute_dt(ts_ns, track.head_last_update_ns, self.config.max_dt_secs)
        } else {
            0.0
        };
        match &mut track.head_kalman {
            None => {
                track.head_kalman = Some(K::new(
                    self.config.kalman_pos_noise,
                    self.config.kalman_vel_noise,
                    self.config.kalman_meas_noise,
                    self.config.kalman_init_uncert,
                    self.config.kalman_vel_decay,
                    x,
                    y,
                    HEAD_W,
                    HEAD_H,
                ));
            }
            Some(kalman) => {
                if dt > 0.0 {
                    kalman.predict(dt);
                }
                kalman.update(x, y, HEAD_W, HEAD_H);
            }
        }
        track.head_last_update_ns = ts_ns;
    }

    fn coast_head<K: KalmanFilter>(&self, track: &mut Track<K>, ts_ns: i64) {
        if let Some(ref mut kalman) = track.head_kalman {
            let dt = compute_dt(ts_ns, track.head_last_update_ns, self.config.max_dt_secs);
            if dt > 0.0 {
                kalman.coast(dt);
            }
        }
        track.head_last_update_ns = ts_ns;
    }
}
