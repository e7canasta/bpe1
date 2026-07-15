// mana-track/src/tracker — Object tracker: IoU association,
// Kalman smoothing, M-de-N confirmation.
//
// Design (informed by single-room, 1–2 fps, 1–2 person context):
//
// - Greedy association (not Hungarian) — with N ≤ 2 the O(n²)
//   scan is faster than building a cost matrix + Kuhn-Munkres.
// - Kalman 4-state [cx,cy,vx,vy] in normalised coords — a fixed
//   camera makes pixel→norm conversion unnecessary.
// - Killed tracks are removed eagerly via retain() — no unbounded
//   growth.
// - ConfidenceGate runs before Kalman so junk is never fed to
//   the filter.
//
// Module layout: this file is the facade + shared data model. The
// `Tracker`/`Track` structs live here (in the ancestor module) so the
// descendant submodules can reach their private fields without widening
// visibility. Behaviour is split by responsibility:
//
// - `geometry`     — pure bbox math (IoU, keypoint bbox).
// - `track`        — per-entity state accessors (`Track`).
// - `core`         — the association/confirm/GC state machine.
// - `multimodal`   — pose + segmentation association.
// - `entity_batch` — `/Entity` wire serialization.

use crate::config::TrackerParams;
use crate::confirm::ConfirmCounter;
use crate::kalman::{BboxKalman, KalmanFilter};
use mana_types::entity::{KeypointWireV1, MAX_KEYPOINTS};
use mana_types::staging::body::{BodyBatchV1, MAX_ENTITIES};

pub mod body;
#[cfg(test)]
mod body_eval;
mod core;
mod entity_batch;
mod geometry;
mod multimodal;
pub mod snapshot;
mod track;

pub use entity_batch::{ENTITY_BATCH_HEADER_SIZE, ENTITY_BATCH_MAX_PAYLOAD};
pub use snapshot::{KeypointSnapshot, TrackSnapshot, TrackerSnapshot};

#[derive(Copy, Clone, Debug)]
pub(super) struct MaskInfo {
    pub offset_x: u32,
    pub offset_y: u32,
    pub width: u16,
    pub height: u16,
}

/// Per-entity tracker state.
struct Track<K: KalmanFilter> {
    id: u64,
    class_id: u16,
    kalman: K,
    confirmer: ConfirmCounter,
    age_frames: u32,
    missed_frames: u32,
    smoothed_confidence: f32,
    last_w: f32,
    last_h: f32,
    /// True once the confirmer has ever reported confirmed — stays set after
    /// unconfirmation so GC can emit a TRACK_STATUS_LOST farewell.
    was_confirmed: bool,

    // ── Multi-modal (P1.1) ─────────────────────────────────
    keypoints: [KeypointWireV1; MAX_KEYPOINTS],
    keypoint_count: u8,
    pose_timestamp_ns: i64,

    // ── Segmentation (P1-post) ─────────────────────────────
    mask_timestamp_ns: i64,
    mask_offset_x: u32,
    mask_offset_y: u32,
    mask_num_counts: u32,
    mask_width: u16,
    mask_height: u16,
    mask_encoding: u8,
    /// Raw CompactMask wire-format payload (12 + 4 * num_counts bytes).
    compact_mask_bytes: Vec<u8>,

    // ── Body state (C1: head only) ──────────────────────
    head_kalman: Option<K>,
    head_provenance: u8,
    head_base_confidence: f32,
    head_last_update_ns: i64,
    /// Timestamp of last Measured update (facial keypoints).
    /// Used to compute `age_ms` — time since last real measurement.
    head_last_measurement_ns: i64,

    // ── Body state (C2: hands + feet) ──────────────────
    hand_l_kalman: Option<K>,
    hand_l_provenance: u8,
    hand_l_base_confidence: f32,
    hand_l_last_update_ns: i64,
    hand_l_last_measurement_ns: i64,

    hand_r_kalman: Option<K>,
    hand_r_provenance: u8,
    hand_r_base_confidence: f32,
    hand_r_last_update_ns: i64,
    hand_r_last_measurement_ns: i64,

    foot_l_kalman: Option<K>,
    foot_l_provenance: u8,
    foot_l_base_confidence: f32,
    foot_l_last_update_ns: i64,
    foot_l_last_measurement_ns: i64,

    foot_r_kalman: Option<K>,
    foot_r_provenance: u8,
    foot_r_base_confidence: f32,
    foot_r_last_update_ns: i64,
    foot_r_last_measurement_ns: i64,

    // ── Body state (C3: torso) ─────────────────────────
    /// Timestamp of last entity detection — used to compute torso age_ms.
    /// Set to ts_ns when missed_frames == 0 (fresh detection).
    torso_last_measurement_ns: i64,
}

/// The tracker — accumulates entity state across frames.
///
/// Generic over its Kalman smoother via [`KalmanFilter`]. Production uses the
/// default `BboxKalman` (constructed with [`Tracker::new`]); the parity bench
/// instantiates `Tracker::<SignalKalman>::with_kalman(..)` to compare filters
/// under identical association/confirm/GC logic.
pub struct Tracker<K: KalmanFilter = BboxKalman> {
    tracks: Vec<Track<K>>,
    next_id: u64,
    params: TrackerParams,
    last_timestamp_ns: Option<i64>,
    last_frame_id: u64,
    last_dt: f32,
    /// Track creations refused because `MAX_TRACKS` was hit — observable
    /// backpressure, never silent (ADR-006 truncation discipline).
    tracks_dropped: u64,
    /// Most recent segmentation frame dimensions (pixels). Forwarded to
    /// EntityBatchV1 so consumers can interpret `mask_offset_{x,y}`.
    /// Zero means unknown — the field is only populated when segmentation
    /// is active. Consumers MUST treat `frame_w=0 || frame_h=0` as
    /// "dimensions not available from this batch" and fall back to their
    /// own frame metadata.
    last_frame_w: u32,
    last_frame_h: u32,
    /// Confirmed tracks that were garbage-collected this tick. Each carries
    /// a farewell entity with `TRACK_STATUS_LOST` and its CompactMask payload
    /// so downstream consumers receive an explicit lost signal rather than a
    /// silent disappearance.
    lost_farewell: Vec<(mana_types::entity::EntityV1, Vec<u8>)>,
    /// Cumulative count of confirmed tracks that have entered the lost state.
    /// Monotonically increasing — consumed by the main loop for telemetry
    /// (`tracker.entity_lost` counter).
    entity_lost_count: u64,
}

impl Tracker<BboxKalman> {
    /// Construct the production tracker (in-tree `BboxKalman` smoother).
    pub fn new(params: TrackerParams) -> Self {
        Self::with_kalman(params)
    }
}

impl<K: KalmanFilter> Tracker<K> {
    /// Estimate body parts for all confirmed tracks and produce a BodyBatchV1.
    pub fn estimate_body_batch(
        &mut self,
        estimators: &mut body::BodyEstimators,
        ts_ns: i64,
        frame_id: u64,
    ) -> BodyBatchV1 {
        let mut batch = BodyBatchV1 {
            frame_id,
            timestamp_ns: ts_ns,
            ..Default::default()
        };
        for track in &mut self.tracks {
            if track.confirmer.is_confirmed() && track.class_id == 0 {
                let parts =
                    estimators.estimate_all(track, ts_ns, self.last_frame_w, self.last_frame_h);
                if (batch.entity_count as usize) < MAX_ENTITIES {
                    let e = &mut batch.entries[batch.entity_count as usize];
                    e.track_id = track.id;
                    e.parts = parts;
                    batch.entity_count += 1;
                }
            }
        }
        batch
    }
}

#[cfg(test)]
pub(crate) mod fixtures {
    use crate::config::TrackerParams;
    use mana_types::detection::DetectionV1;
    use mana_types::entity::MAX_KEYPOINTS;
    use mana_types::pose::{KeypointV1, PoseV1};
    use mana_types::segmentation::SegmentV1;

    pub fn default_params() -> TrackerParams {
        TrackerParams {
            confidence_floor: 0.3,
            iou_threshold: 0.15,
            dist_threshold: 1.5,
            confirm_window: 3,
            confirm_min_present: 2,
            max_age_frames: 10,
            ..Default::default()
        }
    }

    pub fn det(cx_val: f32, cy_val: f32, conf: f32) -> DetectionV1 {
        DetectionV1 {
            cx: cx_val,
            cy: cy_val,
            w: 0.1,
            h: 0.2,
            confidence: conf,
            class_id: 0,
            _pad: 0,
        }
    }

    pub fn pose(keys: &[(f32, f32, f32)], count_override: Option<u32>) -> PoseV1 {
        let mut kps = [KeypointV1 {
            x: 0.0,
            y: 0.0,
            confidence: 0.0,
        }; MAX_KEYPOINTS];
        let count = count_override.unwrap_or(keys.len() as u32);
        for (i, &(x, y, c)) in keys.iter().enumerate() {
            if i >= MAX_KEYPOINTS {
                break;
            }
            kps[i] = KeypointV1 {
                x,
                y,
                confidence: c,
            };
        }
        PoseV1 {
            keypoints: kps,
            confidence: 0.9,
            count,
        }
    }

    pub fn compact_mask_payload(offset_x: u32, offset_y: u32, counts: &[u32]) -> Vec<u8> {
        let mut payload = Vec::with_capacity(12 + 4 * counts.len());
        payload.extend_from_slice(&offset_x.to_ne_bytes());
        payload.extend_from_slice(&offset_y.to_ne_bytes());
        payload.extend_from_slice(&(counts.len() as u32).to_ne_bytes());
        for c in counts {
            payload.extend_from_slice(&c.to_ne_bytes());
        }
        payload
    }

    pub fn segment(cx: f32, cy: f32, w: f32, h: f32, class_id: u16) -> SegmentV1 {
        SegmentV1 {
            cx,
            cy,
            w,
            h,
            class_id,
            confidence: 0.9,
            mask_width: (w * 1920.0) as u16,
            mask_height: (h * 1080.0) as u16,
            mask_encoding: 2, // MASK_ENCODING_COMPACT_MASK as u32
            mask_bytes: 0,    // filled below
            ..Default::default()
        }
    }
}
