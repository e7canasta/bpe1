//! mana-track/src/tracker/body/limb.rs — LimbEstimator (C2: Hands + Feet)
//!
//! Four-instance pattern: one LimbEstimator per extremity (HandL, HandR, FootL, FootR).
//! Each instance is parameterised by COCO keypoint indices, anatomical direction,
//! and a Tier3Strategy (coast or mask).
//!
//! Three-tier estimation per limb:
//!   Tier 1: distal keypoint (wrist/ankle) → Measured
//!   Tier 2: proximal extrapolation (elbow/knee + anchor) → Interpolated
//!   Tier 3: coast (Kalman prediction) or mask extreme → InferredFromPrior

use mana_types::staging::body::{BodyPartV1, PartId, Provenance};

use super::super::Track;
use super::bed_zone::BedZone;
use super::compute_dt;
use super::decayed_confidence;
use super::HEAD_H;
use super::HEAD_W;
use crate::kalman::KalmanFilter;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimbId {
    HandL,
    HandR,
    FootL,
    FootR,
}

impl LimbId {
    fn part_id(self) -> PartId {
        match self {
            Self::HandL => PartId::HandL,
            Self::HandR => PartId::HandR,
            Self::FootL => PartId::FootL,
            Self::FootR => PartId::FootR,
        }
    }

    fn kalman_mut<K: KalmanFilter>(self, t: &mut Track<K>) -> &mut Option<K> {
        match self {
            Self::HandL => &mut t.hand_l_kalman,
            Self::HandR => &mut t.hand_r_kalman,
            Self::FootL => &mut t.foot_l_kalman,
            Self::FootR => &mut t.foot_r_kalman,
        }
    }

    fn provenance_mut<K: KalmanFilter>(self, t: &mut Track<K>) -> &mut u8 {
        match self {
            Self::HandL => &mut t.hand_l_provenance,
            Self::HandR => &mut t.hand_r_provenance,
            Self::FootL => &mut t.foot_l_provenance,
            Self::FootR => &mut t.foot_r_provenance,
        }
    }

    fn base_conf_mut<K: KalmanFilter>(self, t: &mut Track<K>) -> &mut f32 {
        match self {
            Self::HandL => &mut t.hand_l_base_confidence,
            Self::HandR => &mut t.hand_r_base_confidence,
            Self::FootL => &mut t.foot_l_base_confidence,
            Self::FootR => &mut t.foot_r_base_confidence,
        }
    }

    fn last_update_mut<K: KalmanFilter>(self, t: &mut Track<K>) -> &mut i64 {
        match self {
            Self::HandL => &mut t.hand_l_last_update_ns,
            Self::HandR => &mut t.hand_r_last_update_ns,
            Self::FootL => &mut t.foot_l_last_update_ns,
            Self::FootR => &mut t.foot_r_last_update_ns,
        }
    }

    fn last_meas_mut<K: KalmanFilter>(self, t: &mut Track<K>) -> &mut i64 {
        match self {
            Self::HandL => &mut t.hand_l_last_measurement_ns,
            Self::HandR => &mut t.hand_r_last_measurement_ns,
            Self::FootL => &mut t.foot_l_last_measurement_ns,
            Self::FootR => &mut t.foot_r_last_measurement_ns,
        }
    }

    fn base_conf<K: KalmanFilter>(self, t: &Track<K>) -> f32 {
        match self {
            Self::HandL => t.hand_l_base_confidence,
            Self::HandR => t.hand_r_base_confidence,
            Self::FootL => t.foot_l_base_confidence,
            Self::FootR => t.foot_r_base_confidence,
        }
    }

    fn last_update_ns<K: KalmanFilter>(self, t: &Track<K>) -> i64 {
        match self {
            Self::HandL => t.hand_l_last_update_ns,
            Self::HandR => t.hand_r_last_update_ns,
            Self::FootL => t.foot_l_last_update_ns,
            Self::FootR => t.foot_r_last_update_ns,
        }
    }

    fn age_ms<K: KalmanFilter>(self, t: &Track<K>, ts_ns: i64) -> u32 {
        match self {
            Self::HandL => t.hand_l_age_ms(ts_ns),
            Self::HandR => t.hand_r_age_ms(ts_ns),
            Self::FootL => t.foot_l_age_ms(ts_ns),
            Self::FootR => t.foot_r_age_ms(ts_ns),
        }
    }

    fn kalman_cx<K: KalmanFilter>(self, t: &Track<K>) -> f32 {
        match self {
            Self::HandL => t.hand_l_cx(),
            Self::HandR => t.hand_r_cx(),
            Self::FootL => t.foot_l_cx(),
            Self::FootR => t.foot_r_cx(),
        }
    }

    fn kalman_cy<K: KalmanFilter>(self, t: &Track<K>) -> f32 {
        match self {
            Self::HandL => t.hand_l_cy(),
            Self::HandR => t.hand_r_cy(),
            Self::FootL => t.foot_l_cy(),
            Self::FootR => t.foot_r_cy(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier3Strategy {
    Coast,
    Mask,
}

#[derive(Debug, Clone)]
pub struct LimbKalmanParams {
    pub pos_noise: f32,
    pub vel_noise: f32,
    pub meas_noise: f32,
    pub vel_decay: f32,
    pub init_uncert: f32,
    pub max_dt_secs: f32,
    pub conf_decay_per_sec: f32,
    pub max_interpolation_ms: u32,
}

#[derive(Debug, Clone)]
pub struct LimbConfig {
    pub limb_id: LimbId,
    pub distal_kp_idx: usize,
    pub proximal_kp_idx: usize,
    pub anchor_kp_idx: usize,
    pub min_distal_conf: f32,
    pub min_proximal_conf: f32,
    pub distal_ratio: f32,
    pub toward_headboard: bool,
    pub tier3_strategy: Tier3Strategy,
    pub kalman: LimbKalmanParams,
    pub inferred_base_confidence: f32,
    /// Fraction of frame dimension to offset from mask center toward the
    /// bed direction when falling back to mask-extreme (tier 3 fallback).
    /// Default 0.05 (5 % of frame diagonal).
    pub mask_extreme_offset: f32,
}

#[derive(Debug, Clone)]
pub struct LimbEstimator {
    bed_zone: BedZone,
    config: LimbConfig,
}

impl LimbEstimator {
    pub fn new(bed_zone: &BedZone, config: LimbConfig) -> Self {
        assert!(
            config.distal_kp_idx <= 16
                && config.proximal_kp_idx <= 16
                && config.anchor_kp_idx <= 16,
            "COCO keypoint index out of range (max 16)"
        );
        Self {
            bed_zone: bed_zone.clone(),
            config,
        }
    }

    #[allow(private_interfaces)]
    pub(crate) fn estimate<K: KalmanFilter>(
        &self,
        track: &mut Track<K>,
        ts_ns: i64,
        frame_w: u32,
        frame_h: u32,
        torso: &BodyPartV1,
    ) -> BodyPartV1 {
        let pos: Option<(f32, f32, Provenance)> = self
            .try_distal_keypoint(track)
            .or_else(|| self.try_proximal_extrapolation(track, torso))
            .or_else(|| self.try_fallback(track, frame_w, frame_h));

        if let Some((x, y, prov)) = pos {
            self.update_limb_kalman(track, x, y, ts_ns);
            *self.config.limb_id.provenance_mut(track) = prov.to_u8();
            *self.config.limb_id.base_conf_mut(track) = self.compute_base_confidence(track, prov);
            if prov == Provenance::Measured {
                *self.config.limb_id.last_meas_mut(track) = ts_ns;
            }
            let age_ms = if prov == Provenance::Measured {
                0
            } else {
                self.config.limb_id.age_ms(track, ts_ns)
            };
            let confidence = if prov == Provenance::Measured {
                self.config.limb_id.base_conf(track)
            } else {
                decayed_confidence(
                    self.config.limb_id.base_conf(track),
                    age_ms,
                    self.config.kalman.max_interpolation_ms,
                    self.config.kalman.conf_decay_per_sec,
                )
            };
            BodyPartV1::with_point(
                self.config.limb_id.part_id(),
                self.config.limb_id.kalman_cx(track),
                self.config.limb_id.kalman_cy(track),
                prov,
                confidence,
                age_ms,
            )
        } else {
            self.coast_limb(track, ts_ns);
            let age = self.config.limb_id.age_ms(track, ts_ns);
            let conf = decayed_confidence(
                self.config.limb_id.base_conf(track),
                age,
                self.config.kalman.max_interpolation_ms,
                self.config.kalman.conf_decay_per_sec,
            );
            BodyPartV1::with_point(
                self.config.limb_id.part_id(),
                self.config.limb_id.kalman_cx(track),
                self.config.limb_id.kalman_cy(track),
                Provenance::InferredFromPrior,
                conf,
                age,
            )
        }
    }

    fn try_distal_keypoint<K: KalmanFilter>(
        &self,
        track: &Track<K>,
    ) -> Option<(f32, f32, Provenance)> {
        let keys = track.keypoints();
        if self.config.distal_kp_idx >= keys.len() {
            return None;
        }
        let kp = keys[self.config.distal_kp_idx];
        if kp.confidence >= self.config.min_distal_conf
            && kp.confidence > 0.0
            && kp.x.is_finite()
            && kp.y.is_finite()
        {
            Some((kp.x, kp.y, Provenance::Measured))
        } else {
            None
        }
    }

    fn try_proximal_extrapolation<K: KalmanFilter>(
        &self,
        track: &Track<K>,
        torso: &BodyPartV1,
    ) -> Option<(f32, f32, Provenance)> {
        let keys = track.keypoints();
        if self.config.proximal_kp_idx >= keys.len() {
            return None;
        }
        let proximal = keys[self.config.proximal_kp_idx];
        if proximal.confidence < self.config.min_proximal_conf
            || proximal.confidence <= 0.0
            || !proximal.x.is_finite()
            || !proximal.y.is_finite()
        {
            return None;
        }
        let (dir_x, dir_y) = if self.config.anchor_kp_idx < keys.len()
            && keys[self.config.anchor_kp_idx].confidence > 0.0
            && keys[self.config.anchor_kp_idx].x.is_finite()
            && keys[self.config.anchor_kp_idx].y.is_finite()
        {
            let anchor = keys[self.config.anchor_kp_idx];
            let dx = proximal.x - anchor.x;
            let dy = proximal.y - anchor.y;
            let len = (dx * dx + dy * dy).sqrt();
            if len < 1e-6 {
                self.torso_or_bed_direction(torso, proximal.x, proximal.y)
            } else {
                (dx / len, dy / len)
            }
        } else {
            // Anatomical anchor (shoulder/hip) unavailable — use torso center
            // as a stable reference. The vector from torso center to the proximal
            // keypoint naturally encodes the lateral offset: the left elbow is
            // left of the torso midline, the right elbow is right of it.
            self.torso_or_bed_direction(torso, proximal.x, proximal.y)
        };
        let x = proximal.x + dir_x * self.config.distal_ratio;
        let y = proximal.y + dir_y * self.config.distal_ratio;
        Some((x, y, Provenance::Interpolated))
    }

    /// Direction from a torso-derived anchor toward the proximal keypoint.
    ///
    /// Falls back to the bed axis when the torso estimate is unavailable
    /// (sentinel or zero confidence).
    fn torso_or_bed_direction(&self, torso: &BodyPartV1, px: f32, py: f32) -> (f32, f32) {
        if let Some((tcx, tcy, _tw, _th)) = torso.bbox_cxcywh() {
            if torso.confidence > 0.0 && torso.age_ms < u32::MAX {
                let dx = px - tcx;
                let dy = py - tcy;
                let len = (dx * dx + dy * dy).sqrt();
                if len > 1e-6 {
                    return (dx / len, dy / len);
                }
            }
        }
        self.bed_direction()
    }

    fn bed_direction(&self) -> (f32, f32) {
        if self.config.toward_headboard {
            self.bed_zone.toward_headboard()
        } else {
            self.bed_zone.toward_feet()
        }
    }

    fn try_fallback<K: KalmanFilter>(
        &self,
        track: &Track<K>,
        frame_w: u32,
        frame_h: u32,
    ) -> Option<(f32, f32, Provenance)> {
        match self.config.tier3_strategy {
            Tier3Strategy::Coast => None,
            Tier3Strategy::Mask => self.try_mask_extreme(track, frame_w, frame_h),
        }
    }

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
        let (dir_x, dir_y) = self.bed_direction();
        let extreme_x = norm_x + dir_x * self.config.mask_extreme_offset;
        let extreme_y = norm_y + dir_y * self.config.mask_extreme_offset;
        let (cx, cy) = self.bed_zone.clamp(extreme_x, extreme_y);
        Some((cx, cy, Provenance::InferredFromPrior))
    }

    fn compute_base_confidence<K: KalmanFilter>(&self, track: &Track<K>, prov: Provenance) -> f32 {
        match prov {
            Provenance::Measured => self.distal_confidence(track),
            Provenance::Interpolated => self.proximal_confidence(track),
            Provenance::InferredFromPrior => self.config.inferred_base_confidence,
        }
    }

    fn distal_confidence<K: KalmanFilter>(&self, track: &Track<K>) -> f32 {
        let keys = track.keypoints();
        if self.config.distal_kp_idx < keys.len()
            && keys[self.config.distal_kp_idx].confidence.is_finite()
        {
            keys[self.config.distal_kp_idx].confidence.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    fn proximal_confidence<K: KalmanFilter>(&self, track: &Track<K>) -> f32 {
        let keys = track.keypoints();
        if self.config.proximal_kp_idx < keys.len()
            && keys[self.config.proximal_kp_idx].confidence.is_finite()
        {
            keys[self.config.proximal_kp_idx].confidence.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    fn update_limb_kalman<K: KalmanFilter>(
        &self,
        track: &mut Track<K>,
        x: f32,
        y: f32,
        ts_ns: i64,
    ) {
        let last_up = self.config.limb_id.last_update_ns(track);
        let dt = if self.config.limb_id.kalman_mut(track).is_some() {
            compute_dt(ts_ns, last_up, self.config.kalman.max_dt_secs)
        } else {
            0.0
        };
        let kalman = self.config.limb_id.kalman_mut(track);
        match kalman.as_mut() {
            None => {
                *kalman = Some(K::new(
                    self.config.kalman.pos_noise,
                    self.config.kalman.vel_noise,
                    self.config.kalman.meas_noise,
                    self.config.kalman.init_uncert,
                    self.config.kalman.vel_decay,
                    x,
                    y,
                    HEAD_W,
                    HEAD_H,
                ));
            }
            Some(k) => {
                if dt > 0.0 {
                    k.predict(dt);
                }
                k.update(x, y, HEAD_W, HEAD_H);
            }
        }
        *self.config.limb_id.last_update_mut(track) = ts_ns;
    }

    fn coast_limb<K: KalmanFilter>(&self, track: &mut Track<K>, ts_ns: i64) {
        let last_up = self.config.limb_id.last_update_ns(track);
        if let Some(ref mut k) = *self.config.limb_id.kalman_mut(track) {
            let dt = compute_dt(ts_ns, last_up, self.config.kalman.max_dt_secs);
            if dt > 0.0 {
                k.coast(dt);
            }
        }
        *self.config.limb_id.last_update_mut(track) = ts_ns;
    }
}
