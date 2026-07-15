// PoseBatchV1 — A batch of YOLO pose keypoints published on "Pose" service.
//
// Each pose is an array of up to MAX_KEYPOINTS keypoints, each with (x, y, confidence).
// The batch holds up to MAX_POSES poses, bounded for predictable SHM sizing.

pub const MAX_POSES: usize = 32;
pub const MAX_KEYPOINTS: usize = 17; // COCO 17-keypoint skeleton

/// A single keypoint: (x, y) normalized 0..1, confidence 0..1.
#[derive(Copy, Clone, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct KeypointV1 {
    pub x: f32,
    pub y: f32,
    pub confidence: f32,
}

/// A single pose: array of keypoints + overall confidence.
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct PoseV1 {
    pub keypoints: [KeypointV1; MAX_KEYPOINTS],
    pub confidence: f32,
    /// Number of valid keypoints (0..MAX_KEYPOINTS)
    pub count: u32,
}

#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct PoseBatchV1 {
    pub frame_id: u64,
    pub timestamp_ns: i64,
    /// Wire schema version (v2 = BC-012: added model_fingerprint; v3 = BC-017: added source_id).
    pub schema_version: u32,
    /// Cryptographic model identity: SHA-256 of the ONNX model file.
    /// Used for clinical audit trail. (BC-012)
    pub model_fingerprint: [u8; 32],
    pub count: u32,
    pub poses: [PoseV1; MAX_POSES],
    /// FNV-1a-64 of the producing lane's `stream.id`.  0 = unknown.  BC-017.
    /// Occupies the exact slot formerly reserved as `_trailing_pad` (offset
    /// 6840, AFTER `poses`) — all pre-BC-017 field offsets are unchanged, so
    /// a v2 sample misread as v3 yields intact poses and source_id = 0
    /// (the pad was guaranteed zero), never shifted garbage.
    pub source_id: u64,
}

impl PoseBatchV1 {
    pub const CURRENT_SCHEMA_VERSION: u32 = 3;

    /// Set the model fingerprint on this batch (clinical audit trail, BC-012).
    pub fn set_model_fingerprint(&mut self, fp: &[u8; 32]) {
        self.model_fingerprint = *fp;
    }
}

// Compile-time ABI guard (P0 layout doctrine: every wire type gets a static
// size assert). Padding-free: size_of == Σ field sizes for each type.
const _: () = {
    assert!(core::mem::size_of::<KeypointV1>() == 12, "KeypointV1 size");
    assert!(core::mem::size_of::<PoseV1>() == 17 * 12 + 8, "PoseV1 size");
    assert!(
        core::mem::size_of::<PoseBatchV1>() == 8 + 8 + 4 + 32 + 4 + MAX_POSES * (17 * 12 + 8) + 8,
        "PoseBatchV1 size (BC-012: +32 bytes model_fingerprint → 6848; BC-017: _trailing_pad consumed by source_id)",
    );
};

impl PoseBatchV1 {
    pub fn valid(&self) -> &[PoseV1] {
        let count = self.count.min(MAX_POSES as u32) as usize;
        &self.poses[..count]
    }
}

impl crate::SchemaVersioned for PoseBatchV1 {
    const CURRENT_SCHEMA_VERSION: u32 = Self::CURRENT_SCHEMA_VERSION;
    fn schema_version(&self) -> u32 {
        self.schema_version
    }
}

impl Default for KeypointV1 {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            confidence: 0.0,
        }
    }
}

impl Default for PoseV1 {
    fn default() -> Self {
        Self {
            keypoints: [KeypointV1::default(); MAX_KEYPOINTS],
            confidence: 0.0,
            count: 0,
        }
    }
}

impl Default for PoseBatchV1 {
    /// Returns a zeroed batch with `source_id = 0` (unknown lane).
    /// Production decoders MUST propagate `source_id` from the input frame.
    /// `0` means "provenance unknown." BC-017.
    fn default() -> Self {
        Self {
            frame_id: 0,
            timestamp_ns: 0,
            schema_version: Self::CURRENT_SCHEMA_VERSION,
            model_fingerprint: [0u8; 32],
            count: 0,
            source_id: 0,
            poses: [PoseV1::default(); MAX_POSES],
        }
    }
}

// ── iceoryx2 ZeroCopySend ─────────────────────────────────

// Iceoryx2 ZeroCopySend handled by unsafe_impl_shm_send! macro (ADR-001).
unsafe_impl_shm_send!(KeypointV1);
unsafe_impl_shm_send!(PoseV1);
unsafe_impl_shm_send!(PoseBatchV1);

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use std::mem;

    #[test]
    fn layout_keypoint() {
        assert_eq!(mem::size_of::<KeypointV1>(), 12);
        assert_eq!(mem::align_of::<KeypointV1>(), 4);
    }

    #[test]
    fn layout_pose_v1() {
        // 17 keypoints * 12 bytes each = 204, confidence=4, count=4 = 212
        let expected = MAX_KEYPOINTS * 12 + 8;
        assert_eq!(
            mem::size_of::<PoseV1>(),
            expected,
            "ABI BREAK: PoseV1 size = {}",
            mem::size_of::<PoseV1>()
        );
    }

    #[test]
    fn layout_batch() {
        // frame_id=8 + timestamp_ns=8 + schema_version=4 + fingerprint=32 + count=4 + poses=32*212 + source_id=8 = 6848
        let expected = 8 + 8 + 4 + 32 + 4 + MAX_POSES * mem::size_of::<PoseV1>() + 8;
        assert_eq!(mem::size_of::<PoseBatchV1>(), expected);
    }

    #[test]
    fn layout_offsets_pinned() {
        // BC-017 consumed the trailing pad IN PLACE: every pre-BC-017 offset
        // must be unchanged (poses stays at 56), source_id occupies the old
        // pad slot at 6840. A v2 sample misread as v3 must never shift poses.
        assert_eq!(core::mem::offset_of!(PoseBatchV1, frame_id), 0);
        assert_eq!(core::mem::offset_of!(PoseBatchV1, timestamp_ns), 8);
        assert_eq!(core::mem::offset_of!(PoseBatchV1, schema_version), 16);
        assert_eq!(core::mem::offset_of!(PoseBatchV1, model_fingerprint), 20);
        assert_eq!(core::mem::offset_of!(PoseBatchV1, count), 52);
        assert_eq!(core::mem::offset_of!(PoseBatchV1, poses), 56);
        assert_eq!(core::mem::offset_of!(PoseBatchV1, source_id), 6840);
    }
}
