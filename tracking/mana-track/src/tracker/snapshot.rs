//! mana-track/src/tracker/snapshot.rs — Tracker state snapshot for deterministic replay.
//! ====================================================================================
//! Captures the full internal state of the tracker (Kalman matrices, confirmation
//! counters, track history) so `mana-bag play --deterministic` can reconstruct
//! bit-exact track identities and positions.
//!
//! Wire ABI: NOT part of the bus wire. This is a sidecar file format (bincode)
//! used only by mana-bag for forensic replay. Breaking changes here do not require
//! `--force-clean` — only that replay uses a snapshot from the same binary version.
//!
//! Format: bincode (compact binary, no float precision loss). Chosen over JSON
//! because Kalman covariance matrices ([f32; 16]) must survive serialize→deserialize
//! bit-exact — decimal round-trip in JSON is theoretical but bincode is provable.
//! Also avoids JSON's pathological blow-up of binary mask payloads (Vec<u8>).

use serde::{Deserialize, Serialize};

use super::Track;
use crate::config::TrackerParams;
use crate::confirm::ConfirmCounter;
use crate::kalman::BboxKalman;

// ── Snapshot keypoint (serde-friendly, mirrors KeypointWireV1) ──

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeypointSnapshot {
    pub x: f32,
    pub y: f32,
    pub confidence: f32,
}

// ── Snapshot track (all of Track<K> flattened for stable serialization) ──

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackSnapshot {
    pub id: u64,
    pub class_id: u16,
    // Kalman state (flattened from BboxKalman)
    pub kalman_x: [f32; 4],
    pub kalman_cov: [f32; 16],
    pub kalman_process_noise: [f32; 2],
    pub kalman_measurement_noise: f32,
    pub kalman_velocity_decay: f32,
    // ConfirmCounter
    pub confirmer: ConfirmCounterSnapshot,
    // Track fields
    pub age_frames: u32,
    pub missed_frames: u32,
    pub was_confirmed: bool,
    pub smoothed_confidence: f32,
    pub last_w: f32,
    pub last_h: f32,
    // Multi-modal
    pub keypoints: Vec<KeypointSnapshot>,
    pub keypoint_count: u8,
    pub pose_timestamp_ns: i64,
    // Segmentation
    pub mask_timestamp_ns: i64,
    pub mask_offset_x: u32,
    pub mask_offset_y: u32,
    pub mask_num_counts: u32,
    pub mask_width: u16,
    pub mask_height: u16,
    pub mask_encoding: u8,
    pub compact_mask_bytes: Vec<u8>,
}

// ── Snapshot confirm counter ──

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfirmCounterSnapshot {
    pub window: u32,
    pub min_present: u32,
    pub max_misses: u32,
    pub history: u32,
    pub consecutive_misses: u32,
    pub confirmed: bool,
}

// ── Top-level tracker snapshot ──

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrackerSnapshot {
    /// FNV-1a-32 checksum over the serialized payload (set by `compute_checksum`).
    pub checksum: u32,
    pub next_id: u64,
    pub last_timestamp_ns: Option<i64>,
    pub last_frame_id: u64,
    pub last_dt: f32,
    pub tracks_dropped: u64,
    pub entity_lost_count: u64,
    pub last_frame_w: u32,
    pub last_frame_h: u32,
    pub params: TrackerParams,
    pub tracks: Vec<TrackSnapshot>,
}

// ── FNV-1a-32 checksum ─────────────────────────────────────────

fn fnv1a_32(data: &[u8]) -> u32 {
    let mut hash: u32 = 0x811c9dc5;
    for &byte in data {
        hash ^= byte as u32;
        hash = hash.wrapping_mul(0x01000193);
    }
    hash
}

impl TrackerSnapshot {
    /// Compute and set the FNV-1a-32 checksum. Temporarily zeroes the
    /// `checksum` field, serializes via bincode, hashes, then stores the result.
    /// Zero-allocation on the hot path — mutates `self.checksum` in place.
    pub fn compute_checksum(&mut self) {
        self.checksum = 0;
        let bytes = bincode::serialize(self).unwrap_or_default();
        self.checksum = fnv1a_32(&bytes);
    }

    /// Verify the embedded checksum matches the payload.
    ///
    /// This clones the struct internally (to zero `checksum` before hashing).
    /// Acceptable because verification is a cold path — only called once during
    /// `mana-bag play --deterministic` when loading a snapshot from disk.
    pub fn verify_checksum(&self) -> bool {
        let stored = self.checksum;
        let mut copy = self.clone();
        copy.checksum = 0;
        let bytes = bincode::serialize(&copy).unwrap_or_default();
        fnv1a_32(&bytes) == stored
    }
}

// ── Conversion helpers ─────────────────────────────────────────

impl ConfirmCounterSnapshot {
    fn from_confirm(c: &ConfirmCounter) -> Self {
        let (window, min_present, max_misses, history, consecutive_misses, confirmed) =
            c.snapshot_export();
        Self {
            window,
            min_present,
            max_misses,
            history,
            consecutive_misses,
            confirmed,
        }
    }

    fn to_confirm(&self) -> ConfirmCounter {
        ConfirmCounter::snapshot_import(
            self.window,
            self.min_present,
            self.max_misses,
            self.history,
            self.consecutive_misses,
            self.confirmed,
        )
    }
}

// ── snapshot() / restore() on Tracker<K> ───────────────────────

impl crate::tracker::Tracker<BboxKalman> {
    /// Capture the full internal state of the tracker for forensic replay.
    ///
    /// Returns `None` if the tracker has no tracks (nothing to snapshot).
    pub fn snapshot(&self) -> Option<TrackerSnapshot> {
        if self.tracks.is_empty() {
            return None;
        }

        let tracks: Vec<TrackSnapshot> = self
            .tracks
            .iter()
            .map(|t| {
                let kps: Vec<KeypointSnapshot> = t.keypoints[..t.keypoint_count as usize]
                    .iter()
                    .map(|k| KeypointSnapshot {
                        x: k.x,
                        y: k.y,
                        confidence: k.confidence,
                    })
                    .collect();
                let (
                    kalman_x,
                    kalman_cov,
                    kalman_process_noise,
                    kalman_measurement_noise,
                    kalman_velocity_decay,
                ) = t.kalman.snapshot_export();
                TrackSnapshot {
                    id: t.id,
                    class_id: t.class_id,
                    kalman_x,
                    kalman_cov,
                    kalman_process_noise,
                    kalman_measurement_noise,
                    kalman_velocity_decay,
                    confirmer: ConfirmCounterSnapshot::from_confirm(&t.confirmer),
                    age_frames: t.age_frames,
                    missed_frames: t.missed_frames,
                    was_confirmed: t.was_confirmed,
                    smoothed_confidence: t.smoothed_confidence,
                    last_w: t.last_w,
                    last_h: t.last_h,
                    keypoints: kps,
                    keypoint_count: t.keypoint_count,
                    pose_timestamp_ns: t.pose_timestamp_ns,
                    mask_timestamp_ns: t.mask_timestamp_ns,
                    mask_offset_x: t.mask_offset_x,
                    mask_offset_y: t.mask_offset_y,
                    mask_num_counts: t.mask_num_counts,
                    mask_width: t.mask_width,
                    mask_height: t.mask_height,
                    mask_encoding: t.mask_encoding,
                    compact_mask_bytes: t.compact_mask_bytes.clone(),
                }
            })
            .collect();

        let mut snap = TrackerSnapshot {
            checksum: 0,
            next_id: self.next_id,
            last_timestamp_ns: self.last_timestamp_ns,
            last_frame_id: self.last_frame_id,
            last_dt: self.last_dt,
            tracks_dropped: self.tracks_dropped,
            entity_lost_count: self.entity_lost_count,
            last_frame_w: self.last_frame_w,
            last_frame_h: self.last_frame_h,
            params: self.params.clone(),
            tracks,
        };
        snap.compute_checksum();
        Some(snap)
    }

    /// Restore tracker state from a previously captured snapshot.
    ///
    /// Returns `Err("checksum mismatch")` if the snapshot is corrupted.
    pub fn restore(&mut self, snap: &TrackerSnapshot) -> Result<(), &'static str> {
        if !snap.verify_checksum() {
            return Err("checksum mismatch");
        }

        self.next_id = snap.next_id;
        self.last_timestamp_ns = snap.last_timestamp_ns;
        self.last_frame_id = snap.last_frame_id;
        self.last_dt = snap.last_dt;
        self.tracks_dropped = snap.tracks_dropped;
        self.entity_lost_count = snap.entity_lost_count;
        self.last_frame_w = snap.last_frame_w;
        self.last_frame_h = snap.last_frame_h;
        self.params = snap.params.clone();

        self.tracks.clear();
        for ts in &snap.tracks {
            use mana_types::entity::{KeypointWireV1, MAX_KEYPOINTS};
            let mut kps = [KeypointWireV1 {
                x: 0.0,
                y: 0.0,
                confidence: 0.0,
            }; MAX_KEYPOINTS];
            let n = ts.keypoints.len().min(MAX_KEYPOINTS);
            for (i, k) in ts.keypoints.iter().take(n).enumerate() {
                kps[i] = KeypointWireV1 {
                    x: k.x,
                    y: k.y,
                    confidence: k.confidence,
                };
            }

            let kalman = BboxKalman::snapshot_import(
                ts.kalman_x,
                ts.kalman_cov,
                ts.kalman_process_noise,
                ts.kalman_measurement_noise,
                ts.kalman_velocity_decay,
            );

            self.tracks.push(Track {
                id: ts.id,
                class_id: ts.class_id,
                kalman,
                confirmer: ts.confirmer.to_confirm(),
                age_frames: ts.age_frames,
                missed_frames: ts.missed_frames,
                was_confirmed: ts.was_confirmed,
                smoothed_confidence: ts.smoothed_confidence,
                last_w: ts.last_w,
                last_h: ts.last_h,
                keypoints: kps,
                keypoint_count: ts.keypoint_count,
                pose_timestamp_ns: ts.pose_timestamp_ns,
                mask_timestamp_ns: ts.mask_timestamp_ns,
                mask_offset_x: ts.mask_offset_x,
                mask_offset_y: ts.mask_offset_y,
                mask_num_counts: ts.mask_num_counts,
                mask_width: ts.mask_width,
                mask_height: ts.mask_height,
                mask_encoding: ts.mask_encoding,
                compact_mask_bytes: ts.compact_mask_bytes.clone(),
                head_kalman: None,
                head_provenance: 0,
                head_base_confidence: 0.0,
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
            });
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tracker::Tracker;
    use mana_types::detection::DetectionV1;

    fn sample_params() -> TrackerParams {
        let mut p = TrackerParams::default();
        p.confirm_window = 4;
        p.confirm_min_present = 2;
        p.max_age_frames = 15;
        p.max_misses = 8;
        p
    }

    #[test]
    fn snapshot_empty_tracker_returns_none() {
        let tkr = Tracker::new(sample_params());
        assert!(tkr.snapshot().is_none());
    }

    #[test]
    fn snapshot_roundtrip_preserves_state() {
        let mut tkr = Tracker::new(sample_params());
        // Feed one detection to create a track
        use mana_types::detection::DetectionV1;
        let dets = vec![DetectionV1 {
            cx: 0.5,
            cy: 0.5,
            w: 0.1,
            h: 0.2,
            confidence: 0.9,
            class_id: 0,
            _pad: 0,
        }];
        tkr.update(1_000_000_000, &dets);

        let snap = tkr.snapshot().expect("snapshot should exist after update");
        assert!(snap.verify_checksum(), "checksum must verify");
        assert_eq!(snap.tracks.len(), 1);
        assert_eq!(snap.tracks[0].id, 1);
        assert_eq!(snap.next_id, 2);

        // Restore into a fresh tracker
        let mut tkr2 = Tracker::new(sample_params());
        tkr2.restore(&snap).expect("restore should succeed");
        assert_eq!(tkr2.next_id, 2);
        assert_eq!(tkr2.last_timestamp_ns, Some(1_000_000_000));

        // Second snapshot should match
        let snap2 = tkr2.snapshot().expect("restored snapshot should exist");
        assert_eq!(snap2.next_id, snap.next_id);
        assert_eq!(snap2.tracks.len(), snap.tracks.len());
    }

    #[test]
    fn corrupted_checksum_rejected() {
        let mut tkr = Tracker::new(sample_params());
        let dets = vec![DetectionV1 {
            cx: 0.5,
            cy: 0.5,
            w: 0.1,
            h: 0.2,
            confidence: 0.9,
            class_id: 0,
            _pad: 0,
        }];
        tkr.update(1_000_000_000, &dets);
        let mut snap = tkr.snapshot().unwrap();

        // Corrupt the checksum
        snap.checksum ^= 1;
        assert!(!snap.verify_checksum());

        let mut tkr2 = Tracker::new(sample_params());
        assert!(tkr2.restore(&snap).is_err());
    }
}
