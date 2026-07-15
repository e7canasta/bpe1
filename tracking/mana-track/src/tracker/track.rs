//! mana-track/src/tracker/track.rs — per-entity state accessors.
//!
//! `Track` is defined in the parent module (so all submodules can reach its
//! private fields); this file holds the read-only projections used by the
//! state machine (`bbox_cxcywh`) and the wire serializer (`to_entity`).

use super::MaskInfo;
use super::Track;
use crate::kalman::KalmanFilter;
#[cfg(test)]
use mana_types::entity::MAX_KEYPOINTS;
use mana_types::entity::{
    EntityV1, KeypointWireV1, TRACK_STATUS_COASTING, TRACK_STATUS_CONFIRMED, TRACK_STATUS_TENTATIVE,
};

// ── Per-part Kalman accessors ──────────────────────────
//
// Generated via macro to keep the 5 body parts (head/hand_l/hand_r/foot_l/foot_r)
// byte-identical. The age_ms method uses the saturation fix from C1-P16:
// clamps at u32::MAX.saturating_sub(1) to leave u32::MAX as the sentinel.

macro_rules! limb_accessors {
    ($cx:ident, $cy:ident, $age:ident,
     $kalman:ident, $last_update:ident, $last_meas:ident) => {
        pub(crate) fn $cx(&self) -> f32 {
            self.$kalman.as_ref().map_or(0.5, |k| k.cx())
        }
        pub(crate) fn $cy(&self) -> f32 {
            self.$kalman.as_ref().map_or(0.5, |k| k.cy())
        }
        pub(crate) fn $age(&self, ts_ns: i64) -> u32 {
            let ref_ns = if self.$last_meas != 0 {
                self.$last_meas
            } else if self.$last_update != 0 {
                self.$last_update
            } else {
                return u32::MAX;
            };
            let diff_ms = ts_ns.saturating_sub(ref_ns) / 1_000_000;
            let clamped = diff_ms.max(0).min(u32::MAX.saturating_sub(1) as i64);
            clamped as u32
        }
    };
}

impl<K: KalmanFilter> Track<K> {
    pub(super) fn bbox_cxcywh(&self) -> (f32, f32, f32, f32) {
        (self.kalman.cx(), self.kalman.cy(), self.last_w, self.last_h)
    }

    // ── Body state accessors (C1) ────────────────────────────

    pub(crate) fn keypoints(&self) -> &[KeypointWireV1] {
        &self.keypoints[..self.keypoint_count as usize]
    }

    pub(crate) fn mask_info(&self) -> Option<MaskInfo> {
        if self.mask_width == 0 || self.mask_height == 0 {
            return None;
        }
        Some(MaskInfo {
            offset_x: self.mask_offset_x,
            offset_y: self.mask_offset_y,
            width: self.mask_width,
            height: self.mask_height,
        })
    }

    limb_accessors!(
        head_cx,
        head_cy,
        head_age_ms,
        head_kalman,
        head_last_update_ns,
        head_last_measurement_ns
    );
    limb_accessors!(
        hand_l_cx,
        hand_l_cy,
        hand_l_age_ms,
        hand_l_kalman,
        hand_l_last_update_ns,
        hand_l_last_measurement_ns
    );
    limb_accessors!(
        hand_r_cx,
        hand_r_cy,
        hand_r_age_ms,
        hand_r_kalman,
        hand_r_last_update_ns,
        hand_r_last_measurement_ns
    );
    limb_accessors!(
        foot_l_cx,
        foot_l_cy,
        foot_l_age_ms,
        foot_l_kalman,
        foot_l_last_update_ns,
        foot_l_last_measurement_ns
    );
    limb_accessors!(
        foot_r_cx,
        foot_r_cy,
        foot_r_age_ms,
        foot_r_kalman,
        foot_r_last_update_ns,
        foot_r_last_measurement_ns
    );

    // ── Test helpers (behind cfg(test)) ─────────────────────

    #[cfg(test)]
    pub(crate) fn default_for_test() -> Self {
        use crate::confirm::ConfirmCounter;
        use mana_types::entity::MAX_KEYPOINTS;
        Self {
            id: 1,
            class_id: 0,
            kalman: K::new(5e-5, 1e-3, 5e-4, 1.0, 1.0, 0.5, 0.5, 0.2, 0.4),
            confirmer: ConfirmCounter::new(3, 2, 10),
            age_frames: 5,
            missed_frames: 0,
            smoothed_confidence: 0.8,
            last_w: 0.2,
            last_h: 0.4,
            was_confirmed: true,
            keypoints: [KeypointWireV1::default(); MAX_KEYPOINTS],
            keypoint_count: 0,
            pose_timestamp_ns: 0,
            mask_timestamp_ns: 0,
            mask_offset_x: 0,
            mask_offset_y: 0,
            mask_num_counts: 0,
            mask_width: 0,
            mask_height: 0,
            mask_encoding: 0,
            compact_mask_bytes: Vec::new(),
            head_kalman: None,
            head_provenance: 0,
            head_base_confidence: 0.8,
            head_last_update_ns: 0,
            head_last_measurement_ns: 0,
            hand_l_kalman: None,
            hand_l_provenance: 0,
            hand_l_base_confidence: 0.0,
            hand_l_last_update_ns: 0,
            hand_l_last_measurement_ns: 0,
            hand_r_kalman: None,
            hand_r_provenance: 0,
            hand_r_base_confidence: 0.0,
            hand_r_last_update_ns: 0,
            hand_r_last_measurement_ns: 0,
            foot_l_kalman: None,
            foot_l_provenance: 0,
            foot_l_base_confidence: 0.0,
            foot_l_last_update_ns: 0,
            foot_l_last_measurement_ns: 0,
            foot_r_kalman: None,
            foot_r_provenance: 0,
            foot_r_base_confidence: 0.0,
            foot_r_last_update_ns: 0,
            foot_r_last_measurement_ns: 0,
            torso_last_measurement_ns: 0,
        }
    }

    #[cfg(test)]
    pub(crate) fn test_set_keypoints(&mut self, kps: [KeypointWireV1; MAX_KEYPOINTS]) {
        self.keypoints = kps;
        self.keypoint_count = MAX_KEYPOINTS as u8;
    }

    #[cfg(test)]
    pub(crate) fn test_clear_keypoints(&mut self) {
        self.keypoints = [KeypointWireV1::default(); MAX_KEYPOINTS];
        self.keypoint_count = 0;
    }

    #[cfg(test)]
    pub(crate) fn test_set_mask_info(&mut self, ox: u32, oy: u32, w: u16, h: u16) {
        self.mask_offset_x = ox;
        self.mask_offset_y = oy;
        self.mask_width = w;
        self.mask_height = h;
        self.mask_timestamp_ns = 1_000_000_000;
    }

    pub(super) fn to_entity(&self) -> EntityV1 {
        EntityV1 {
            track_id: self.id,
            cx: self.kalman.cx(),
            cy: self.kalman.cy(),
            w: self.last_w,
            h: self.last_h,
            confidence: self.smoothed_confidence.clamp(0.0, 1.0),
            vx: self.kalman.vx(),
            vy: self.kalman.vy(),
            class_id: self.class_id,
            age_frames: self.age_frames,
            missed_frames: self.missed_frames,
            status: if self.confirmer.is_confirmed() {
                if self.missed_frames > 0 {
                    TRACK_STATUS_COASTING
                } else {
                    TRACK_STATUS_CONFIRMED
                }
            } else {
                TRACK_STATUS_TENTATIVE
            },
            keypoints: self.keypoints,
            keypoint_count: self.keypoint_count,
            pose_timestamp_ns: self.pose_timestamp_ns,
            mask_timestamp_ns: self.mask_timestamp_ns,
            mask_offset_x: self.mask_offset_x,
            mask_offset_y: self.mask_offset_y,
            mask_offset: 0, // filled by the batch writer during tail assembly
            mask_num_counts: self.mask_num_counts,
            mask_width: self.mask_width,
            mask_height: self.mask_height,
            mask_encoding: self.mask_encoding,
            ..Default::default()
        }
    }
}
