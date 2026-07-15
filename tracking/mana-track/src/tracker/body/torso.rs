//! mana-track/src/tracker/body/torso.rs — TorsoEstimator (C3)
//!
//! The torso is a region (BBox), not a point. It derives from the entity bbox
//! tracked by the entity-level Kalman — no new Kalman needed. Head position
//! provides orientation, the bed zone provides spatial bounds, and the
//! segmentation mask refines dimensions when available.
//!
//! Provenance:
//!   Measured           — fresh detection with conf ≥ min_entity_conf
//!   Interpolated       — fresh detection near threshold (smooth transition)
//!   InferredFromPrior  — entity is coasting or conf far below threshold
//!
//! Unlike Head/Limb which use a flat inferred_base_confidence for their
//! InferredFromPrior path, Torso multiplies entity_conf × inferred_base_confidence
//! because it has no own Kalman: the entity Kalman's confidence IS its primary
//! signal. The flat value would ignore how strong the entity tracker's belief is.

use mana_types::staging::body::{BodyPartV1, PartId, Provenance};

use super::super::Track;
use super::bed_zone::BedZone;
use super::{compute_dt, decayed_confidence};
use crate::kalman::KalmanFilter;

#[derive(Debug, Clone)]
pub struct TorsoConfig {
    pub min_entity_conf: f32,
    pub torso_height_ratio: f32,
    pub torso_width_ratio: f32,
    pub mask_width_scale: f32,
    pub mask_height_scale: f32,
    pub conf_decay_per_sec: f32,
    pub max_interpolation_ms: u32,
    pub max_dt_secs: f32,
    pub inferred_base_confidence: f32,
    /// Fraction of `min_entity_conf` defining the Interpolated transition zone
    /// width. Default 0.3 — interpolation spans from 70 % to 100 % of threshold.
    pub interpolation_margin_ratio: f32,
}

#[derive(Debug, Clone)]
pub struct TorsoEstimator {
    bed_zone: BedZone,
    config: TorsoConfig,
}

impl TorsoEstimator {
    pub fn new(bed_zone: &BedZone, config: TorsoConfig) -> Self {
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
        head: &BodyPartV1,
    ) -> BodyPartV1 {
        let entity_cx = track.kalman.cx();
        let entity_cy = track.kalman.cy();
        let entity_w = track.last_w;
        let entity_h = track.last_h;
        let entity_conf = track.smoothed_confidence;

        if track.missed_frames == 0 {
            track.torso_last_measurement_ns = ts_ns;
        }

        let (prov, base_conf, age_ms) = self.determine_provenance(track, entity_conf, ts_ns);

        let (refined_cx, refined_cy) =
            self.adjust_center_from_head(entity_cx, entity_cy, entity_h, head);
        let (torso_cx, torso_cy) = self.bed_zone.clamp(refined_cx, refined_cy);
        let (torso_w, torso_h) =
            self.refine_dimensions(entity_w, entity_h, track, frame_w, frame_h, prov);

        let confidence = if prov == Provenance::Measured {
            base_conf
        } else {
            decayed_confidence(
                base_conf,
                age_ms,
                self.config.max_interpolation_ms,
                self.config.conf_decay_per_sec,
            )
        };

        BodyPartV1::with_bbox(
            PartId::Torso,
            torso_cx,
            torso_cy,
            torso_w,
            torso_h,
            prov,
            confidence,
            age_ms,
        )
    }

    fn determine_provenance(
        &self,
        track: &Track<impl KalmanFilter>,
        entity_conf: f32,
        ts_ns: i64,
    ) -> (Provenance, f32, u32) {
        if track.missed_frames > 0 {
            let base = entity_conf * self.config.inferred_base_confidence;
            return (
                Provenance::InferredFromPrior,
                base,
                self.compute_age_ms(track, ts_ns),
            );
        }

        if entity_conf >= self.config.min_entity_conf {
            return (Provenance::Measured, entity_conf, 0);
        }

        let margin = (self.config.min_entity_conf * self.config.interpolation_margin_ratio)
            .max(f32::MIN_POSITIVE);
        let lower = self.config.min_entity_conf - margin;
        if entity_conf >= lower {
            let t = (entity_conf - lower) / margin;
            let base = entity_conf
                * (self.config.inferred_base_confidence
                    + (1.0 - self.config.inferred_base_confidence) * t);
            return (Provenance::Interpolated, base, 0);
        }

        let base = entity_conf * self.config.inferred_base_confidence;
        (
            Provenance::InferredFromPrior,
            base,
            self.compute_age_ms(track, ts_ns),
        )
    }

    fn compute_age_ms(&self, track: &Track<impl KalmanFilter>, ts_ns: i64) -> u32 {
        if track.torso_last_measurement_ns == 0 {
            u32::MAX
        } else {
            let dt = compute_dt(
                ts_ns,
                track.torso_last_measurement_ns,
                self.config.max_dt_secs,
            );
            (dt * 1000.0).min(u32::MAX as f32) as u32
        }
    }

    /// Shift the entity bbox center toward the feet from the head position.
    ///
    /// Uses both head.x and head.y: the vector from head to entity center
    /// is projected onto the bed footboard direction to place the torso
    /// between head and feet. Fallback: entity center unchanged.
    fn adjust_center_from_head(
        &self,
        ecx: f32,
        ecy: f32,
        eh: f32,
        head: &BodyPartV1,
    ) -> (f32, f32) {
        if head.confidence <= 0.0 {
            return (ecx, ecy);
        }
        if let Some((hx, hy)) = head.point_xy() {
            let (feet_dx, feet_dy) = self.bed_zone.toward_feet();
            let dhx = ecx - hx;
            let dhy = ecy - hy;
            let dist = (dhx * dhx + dhy * dhy).sqrt();
            if dist < 0.005 {
                return (ecx, ecy);
            }
            let along_bed = dhx * feet_dx + dhy * feet_dy;
            let offset = if along_bed > 0.0 {
                along_bed * 0.6
            } else {
                eh * 0.15
            };
            let cy = ecy + feet_dy * offset;
            let cx = ecx + feet_dx * offset;
            (cx, cy)
        } else {
            (ecx, ecy)
        }
    }

    /// Refine torso dimensions using the segmentation mask when available.
    ///
    /// The mask gives a person-shaped crop — scaling it to approximate
    /// torso proportions produces a tighter BBox than fixed ratios alone.
    /// Without a mask, falls back to entity-bbox ratios.
    fn refine_dimensions<K: KalmanFilter>(
        &self,
        ew: f32,
        eh: f32,
        track: &Track<K>,
        frame_w: u32,
        frame_h: u32,
        prov: Provenance,
    ) -> (f32, f32) {
        let base_w = ew * self.config.torso_width_ratio;
        let base_h = eh * self.config.torso_height_ratio;

        if let Some(mask) = track.mask_info() {
            if frame_w > 0 && frame_h > 0 {
                let mask_w = mask.width as f32 / frame_w as f32;
                let mask_h = mask.height as f32 / frame_h as f32;
                let blend = if prov == Provenance::Measured {
                    0.45
                } else {
                    0.65
                };
                let w = (base_w * (1.0 - blend) + mask_w * self.config.mask_width_scale * blend)
                    .min(ew)
                    .max(0.02);
                let h = (base_h * (1.0 - blend) + mask_h * self.config.mask_height_scale * blend)
                    .min(eh)
                    .max(0.02);
                return (w, h);
            }
        }
        (base_w.max(0.02), base_h.max(0.02))
    }
}
