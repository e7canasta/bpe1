//! mana-track/src/tracker/body/bundle.rs — BodyEstimators composite (C3)
//!
//! Holds one estimator per body part and orchestrates the estimation DAG.
//!
//! DAG (C3): Head → Torso → Limbs → MHP refine.
//! Dependencies are passed as parameters, not implicit in Track state.
//! The compiler enforces the call order.

use mana_types::staging::body::{BodyPartV1, PartId};

use super::super::Track;
use super::calibration::CalibrationDriftDetector;
use super::head::HeadEstimator;
use super::limb::LimbEstimator;
use super::mhp::MhpEstimator;
use super::torso::TorsoEstimator;
use super::PART_COUNT;
use crate::kalman::KalmanFilter;

#[derive(Debug, Clone)]
pub struct BodyEstimators {
    pub head: HeadEstimator,
    pub torso: TorsoEstimator,
    pub hand_l: LimbEstimator,
    pub hand_r: LimbEstimator,
    pub foot_l: LimbEstimator,
    pub foot_r: LimbEstimator,
    /// Optional MHP region fusion — when present, refines
    /// confidence by cross-referencing keypoint estimates
    /// against anatomical regions derived from the mask.
    pub mhp: Option<MhpEstimator>,
    /// Optional calibration drift detector — monitors body
    /// part positions relative to the configured bed zone
    /// for systematic drift indicating camera displacement.
    pub calibration: Option<CalibrationDriftDetector>,
}

impl BodyEstimators {
    pub fn new(
        head: HeadEstimator,
        torso: TorsoEstimator,
        hand_l: LimbEstimator,
        hand_r: LimbEstimator,
        foot_l: LimbEstimator,
        foot_r: LimbEstimator,
    ) -> Self {
        Self {
            head,
            torso,
            hand_l,
            hand_r,
            foot_l,
            foot_r,
            mhp: None,
            calibration: None,
        }
    }

    /// Set the MHP estimator for region fusion (optional).
    pub fn with_mhp(mut self, mhp: MhpEstimator) -> Self {
        self.mhp = Some(mhp);
        self
    }

    /// Set the calibration drift detector (optional).
    pub fn with_calibration(mut self, calibration: CalibrationDriftDetector) -> Self {
        self.calibration = Some(calibration);
        self
    }

    /// Run the estimation DAG for one track.
    ///
    /// Call order encodes the DAG:
    ///   Nivel 0: Head (keypoints + mask + bed, no deps)
    ///   Nivel 1: Torso (entity bbox + BedZone + Head)
    ///   Nivel 2: Limbs × 4 (keypoints + bed, receive Torso for orientation)
    ///   Nivel 3: MHP refines confidence via region-keypoint agreement
    #[allow(private_interfaces)]
    #[must_use = "BodyPartV1 array must be consumed; side-effects in track happen regardless"]
    pub fn estimate_all<K: KalmanFilter>(
        &mut self,
        track: &mut Track<K>,
        ts_ns: i64,
        frame_w: u32,
        frame_h: u32,
    ) -> [BodyPartV1; PART_COUNT] {
        let mut parts = [BodyPartV1::default(); PART_COUNT];
        // Nivel 0 — Head: sin dependencias
        let head = self.head.estimate(track, ts_ns, frame_w, frame_h);
        parts[PartId::Head as usize] = head;
        // Nivel 1 — Torso: depende de Head para orientación anatómica
        let torso = self.torso.estimate(track, ts_ns, frame_w, frame_h, &head);
        parts[PartId::Torso as usize] = torso;
        // Nivel 2 — Limbs: reciben Torso (orientación para extrapolación en C3)
        parts[PartId::HandL as usize] =
            self.hand_l.estimate(track, ts_ns, frame_w, frame_h, &torso);
        parts[PartId::HandR as usize] =
            self.hand_r.estimate(track, ts_ns, frame_w, frame_h, &torso);
        parts[PartId::FootL as usize] =
            self.foot_l.estimate(track, ts_ns, frame_w, frame_h, &torso);
        parts[PartId::FootR as usize] =
            self.foot_r.estimate(track, ts_ns, frame_w, frame_h, &torso);
        // Nivel 3 — MHP: cross-references keypoint estimates with anatomical regions
        if let Some(ref mhp) = self.mhp {
            mhp.refine(&mut parts, track, frame_w, frame_h);
        }
        // Nivel 4 — Calibration drift: monitors parts relative to bed zone
        if let Some(ref mut cal) = self.calibration {
            let detected = cal.evaluate(&parts, track.id, track.age_frames);
            if detected {
                tracing::warn!(
                    target: "alarm",
                    track_id = track.id,
                    head_baseline = cal.head_baseline(),
                    head_ema = cal.head_ema(),
                    torso_baseline = cal.torso_baseline(),
                    torso_ema = cal.torso_ema(),
                    "CALIBRATION DRIFT DETECTED — body part positions have shifted \
                     relative to configured bed zone (camera may have been moved)"
                );
                mana_pulse::counter("body.calibration_drift").inc();
            }
        }
        parts
    }
}
