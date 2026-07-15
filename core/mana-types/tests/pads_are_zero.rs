// mana-types/tests/pads_are_zero.rs — Verify _pad fields are zero-initialized.
//
// All `#[repr(C)]` wire types with `bytemuck::Pod + Zeroable` carry explicit
// `_pad` fields for alignment fill.  These fields are `pub` because Pod requires
// all fields to be public (bytemuck transmutes through `&[u8]`), but they MUST
// never be written to — the bytes are consumed by `bytemuck::bytes_of()` and
// the resulting buffer is transmitted verbatim.
//
// This test ensures that `bytemuck::zeroed()` (the standard construction path)
// produces all-zero padding.  The CI `staging_sizes` test guarantees the field
// *counts* match; this test guarantees the *content* is sane.

use bytemuck::Zeroable;

use mana_types::alarm::AlarmV1;
use mana_types::clinical_signal::ClinicalSignalV1;
use mana_types::clinical_state::ClinicalStateV1;
use mana_types::degraded::DegradedV1;
use mana_types::entity::EntityBatchV1;
use mana_types::scene_msg::SceneEntityV1;
use mana_types::scene_msg::SceneMsgV1;
use mana_types::scene_msg::ZoneV1;

macro_rules! assert_pad_zero_bytes {
    ($type:ty, [$($field:ident),+ $(,)?]) => {
        #[allow(non_snake_case)]
        {
            let v: $type = <$type>::zeroed();
            $(
                let bytes = bytemuck::bytes_of(&v.$field);
                let all_zero = bytes.iter().all(|&b| b == 0);
                assert!(
                    all_zero,
                    concat!(stringify!($type), ".", stringify!($field), " is not zero — pad must be zero-initialized")
                );
            )+
        }
    };
}

#[test]
fn scene_entity_v1_pads_are_zero() {
    assert_pad_zero_bytes!(SceneEntityV1, [_pad]);
}

#[test]
fn scene_msg_v1_pads_are_zero() {
    assert_pad_zero_bytes!(SceneMsgV1, [_pad1, _pad2]);
}

#[test]
fn zone_v1_pads_are_zero() {
    assert_pad_zero_bytes!(ZoneV1, [_pad]);
}

#[test]
fn alarm_v1_pads_are_zero() {
    assert_pad_zero_bytes!(AlarmV1, [_pad_severity, _pad]);
}

#[test]
fn clinical_signal_v1_pads_are_zero() {
    assert_pad_zero_bytes!(ClinicalSignalV1, [_pad, _pad_align]);
}

#[test]
fn clinical_state_v1_pads_are_zero() {
    assert_pad_zero_bytes!(ClinicalStateV1, [_pad, _pad2, _pad3]);
}

#[test]
fn entity_batch_v1_pads_are_zero() {
    assert_pad_zero_bytes!(EntityBatchV1, [_pad1]);
}

#[test]
fn degraded_v1_pads_are_zero() {
    assert_pad_zero_bytes!(DegradedV1, [_pad, _trailing_pad]);
}
