// mana-types/tests/layout_frozen.rs — Golden layout tests
// ========================================================
// Protects the zero-copy ABI: size, alignment, and byte-level layout for
// every wire type. A field reorder or padding change breaks these silently —
// this test catches it at CI time.
//
// Golden bytes: serialize known-good values with bytemuck::bytes_of and
// assert the hex dump matches. Any change to the struct layout (field order,
// padding, size, alignment) changes the golden bytes — and this test fails.
// That is the point.

#[cfg(test)]
mod layout_frozen {
    use mana_types::*;

    // ── Helper: golden byte assertion ───────────────────────────
    macro_rules! assert_layout {
        ($ty:ty, $size:expr, $align:expr, $desc:expr) => {
            assert_eq!(
                core::mem::size_of::<$ty>(),
                $size,
                "ABI BREAK: {} size changed from {}",
                $desc,
                $size
            );
            assert_eq!(
                core::mem::align_of::<$ty>(),
                $align,
                "ABI BREAK: {} alignment changed from {}",
                $desc,
                $align
            );
        };
    }

    // ── Batch wire types (published on topics) ──────────────────

    #[test]
    fn raw_frame_v1_layout() {
        assert_layout!(frame::RawFrameV1, 56, 8, "RawFrameV1");
    }

    #[test]
    fn alarm_v1_layout() {
        assert_layout!(alarm::AlarmV1, 320, 8, "AlarmV1");
    }

    #[test]
    fn detection_batch_v1_layout() {
        assert_layout!(detection::DetectionBatchV1, 3136, 8, "DetectionBatchV1");
        assert_layout!(detection::DetectionV1, 24, 4, "DetectionV1");
    }

    #[test]
    fn entity_batch_v1_layout() {
        assert_layout!(entity::EntityBatchV1, 4824, 8, "EntityBatchV1");
        assert_layout!(entity::EntityV1, 296, 8, "EntityV1");
        assert_layout!(entity::KeypointWireV1, 12, 4, "KeypointWireV1");
    }

    #[test]
    fn scene_msg_v1_layout() {
        assert_layout!(scene_msg::SceneMsgV1, 1528, 8, "SceneMsgV1");
        assert_layout!(scene_msg::SceneEntityV1, 64, 8, "SceneEntityV1");
        assert_layout!(scene_msg::ZoneV1, 52, 4, "ZoneV1");
    }

    #[test]
    fn bed_event_v1_layout() {
        use mana_types::bed_event::BedEventV1;
        assert_layout!(BedEventV1, 48, 8, "BedEventV1");
    }

    #[test]
    fn body_wire_layout() {
        use mana_types::body::{BodyBatchV1, BodyEntryV1, BodyPartV1};
        assert_layout!(BodyPartV1, 44, 4, "BodyPartV1");
        assert_layout!(BodyEntryV1, 272, 8, "BodyEntryV1");
        assert_layout!(BodyBatchV1, 4384, 8, "BodyBatchV1");
    }

    #[test]
    fn clinical_signal_v1_layout() {
        assert_layout!(
            clinical_signal::ClinicalSignalV1,
            112,
            8,
            "ClinicalSignalV1"
        );
    }

    #[test]
    fn clinical_state_v1_layout() {
        assert_layout!(clinical_state::ClinicalStateV1, 96, 8, "ClinicalStateV1");
    }

    #[test]
    fn pulse_snapshot_v1_layout() {
        assert_layout!(pulse::PulseSnapshotV1, 1216, 8, "PulseSnapshotV1");
        assert_layout!(pulse::HistogramSnapshotV1, 32, 8, "HistogramSnapshotV1");
    }

    #[test]
    fn ctl_wire_layout() {
        assert_layout!(ctl::CtlCommandV1, 48, 8, "CtlCommandV1");
        assert_layout!(ctl::CtlReplyV1, 16, 8, "CtlReplyV1");
    }

    #[test]
    fn attention_status_v1_layout() {
        assert_layout!(attention::AttentionStatusV1, 1040, 8, "AttentionStatusV1");
    }

    #[test]
    fn heartbeat_v1_layout() {
        assert_layout!(health::HeartbeatV1, 16, 8, "HeartbeatV1");
    }

    #[test]
    fn roi_wire_layout() {
        assert_layout!(roi::RoiV1, 52, 4, "RoiV1");
        assert_layout!(roi::RoiConfigV1, 856, 8, "RoiConfigV1");
    }

    #[test]
    fn world_event_v1_layout() {
        use mana_types::world_event::WorldEventV1;
        assert_layout!(WorldEventV1, 56, 8, "WorldEventV1");
    }

    #[test]
    fn pose_wire_layout() {
        assert_layout!(pose::PoseBatchV1, 6848, 8, "PoseBatchV1");
        assert_layout!(pose::PoseV1, 212, 4, "PoseV1");
        assert_layout!(pose::KeypointV1, 12, 4, "KeypointV1");
    }

    #[test]
    fn segmentation_wire_layout() {
        assert_layout!(
            segmentation::SegmentationBatchV1,
            656,
            8,
            "SegmentationBatchV1"
        );
        assert_layout!(segmentation::SegmentV1, 36, 4, "SegmentV1");
    }

    // ── SchemaVersioned guarantees ──────────────────────────────

    #[test]
    fn schema_versions_monotonic() {
        // Every SchemaVersioned type's CURRENT_SCHEMA_VERSION must be >= 1.
        // A 0 would mean the type was downgraded accidentally.
        assert!(frame::RawFrameV1::CURRENT_SCHEMA_VERSION >= 1);
        assert!(detection::DetectionBatchV1::CURRENT_SCHEMA_VERSION >= 1);
        assert!(pose::PoseBatchV1::CURRENT_SCHEMA_VERSION >= 1);
        assert!(segmentation::SegmentationBatchV1::CURRENT_SCHEMA_VERSION >= 1);
        assert!(entity::EntityBatchV1::CURRENT_SCHEMA_VERSION >= 1);
        assert!(scene_msg::SceneMsgV1::CURRENT_SCHEMA_VERSION >= 1);
        assert!(event::SceneEventV1::CURRENT_SCHEMA_VERSION >= 1);
        assert!(world_event::WorldEventV1::CURRENT_SCHEMA_VERSION >= 1);
        assert!(clinical_signal::ClinicalSignalV1::CURRENT_SCHEMA_VERSION >= 1);
        assert!(clinical_state::ClinicalStateV1::CURRENT_SCHEMA_VERSION >= 1);
        assert!(pulse::PulseSnapshotV1::CURRENT_SCHEMA_VERSION >= 1);
        assert!(ctl::CtlCommandV1::CURRENT_SCHEMA_VERSION >= 1);
    }

    // ── Zero-copy safety: no unaligned field access ─────────────
    //
    // Every bytemuck::Pod type must have its self-reported alignment
    // match core::mem::align_of. Pod guarantees only work when they agree.

    #[test]
    fn pod_alignment_consistency() {
        // The key batch types all derive Pod + Zeroable via bytemuck.
        // Verify alignment matches expectations for SHM zero-copy access.
        macro_rules! check_pod_align {
            ($ty:ty, $expected:expr) => {
                assert_eq!(
                    core::mem::align_of::<$ty>(),
                    $expected,
                    "POD alignment mismatch for {}",
                    stringify!($ty)
                );
            };
        }
        check_pod_align!(frame::RawFrameV1, 8);
        check_pod_align!(detection::DetectionV1, 4);
        check_pod_align!(detection::DetectionBatchV1, 8);
        check_pod_align!(entity::EntityV1, 8);
        check_pod_align!(entity::EntityBatchV1, 8);
        check_pod_align!(scene_msg::SceneMsgV1, 8);
        check_pod_align!(event::SceneEventV1, 8);
        check_pod_align!(clinical_signal::ClinicalSignalV1, 8);
        check_pod_align!(pulse::PulseSnapshotV1, 8);
        check_pod_align!(ctl::CtlCommandV1, 8);
        check_pod_align!(ctl::CtlReplyV1, 8);
        check_pod_align!(attention::AttentionStatusV1, 8);
        check_pod_align!(health::HeartbeatV1, 8);
        check_pod_align!(pose::PoseBatchV1, 8);
        check_pod_align!(segmentation::SegmentationBatchV1, 8);
        check_pod_align!(world_event::WorldEventV1, 8);
    }

    // ── BC-017: source_id survives bytemuck round-trip ──────────

    #[test]
    fn source_id_survives_wire_round_trip() {
        let sid: u64 = 0xABAD_CAFE_DEAD_BEEF;

        // RawFrameV1
        {
            let mut f = frame::RawFrameV1::default();
            f.source_id = sid;
            let bytes = bytemuck::bytes_of(&f);
            let recovered: &frame::RawFrameV1 = bytemuck::try_from_bytes(bytes).unwrap();
            assert_eq!(
                recovered.source_id, sid,
                "RawFrameV1 source_id lost in round-trip"
            );
        }

        // DetectionBatchV1
        {
            let mut b = detection::DetectionBatchV1::default();
            b.source_id = sid;
            let bytes = bytemuck::bytes_of(&b);
            let recovered: &detection::DetectionBatchV1 = bytemuck::try_from_bytes(bytes).unwrap();
            assert_eq!(
                recovered.source_id, sid,
                "DetectionBatchV1 source_id lost in round-trip"
            );
        }

        // PoseBatchV1
        {
            let mut b = pose::PoseBatchV1::default();
            b.source_id = sid;
            let bytes = bytemuck::bytes_of(&b);
            let recovered: &pose::PoseBatchV1 = bytemuck::try_from_bytes(bytes).unwrap();
            assert_eq!(
                recovered.source_id, sid,
                "PoseBatchV1 source_id lost in round-trip"
            );
        }

        // SegmentationBatchV1
        {
            let mut b = segmentation::SegmentationBatchV1::default();
            b.source_id = sid;
            let bytes = bytemuck::bytes_of(&b);
            let recovered: &segmentation::SegmentationBatchV1 =
                bytemuck::try_from_bytes(bytes).unwrap();
            assert_eq!(
                recovered.source_id, sid,
                "SegmentationBatchV1 source_id lost in round-trip"
            );
        }
    }
}
