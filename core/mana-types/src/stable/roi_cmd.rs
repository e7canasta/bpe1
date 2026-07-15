//! Live ROI command wire type.
//!
//! mana-calib publishes RoiCommandV1 on {prefix}/RoiCommand.
//! mana-inference subscribes and applies the ROI live via ArcSwap.
//!
//! HOT PARAMS (runtime config without disk TOML): first instance of the
//! planned-but-unbuilt CtlParams pattern (see ctl.rs:8-14). Scoped to ROI.
//!
//! Layout: 64 bytes, #[repr(C)], zero-copy over iceoryx2 SHM.

/// Live ROI update sent by the calibration tool.
/// Published on `{prefix}/RoiCommand`.
#[derive(Copy, Clone, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct RoiCommandV1 {
    /// Monotonic sequence number — ordering/dedup.
    pub sequence: u64,
    /// Wire schema version (currently 1).
    pub schema_version: u8,
    /// 0 = full, 1 = center_square, 2 = rect, 3 = bed.
    pub mode: u8,
    /// Alignment padding: `u8 + u8 + 2 = 4` → next field (f32) is 4-byte aligned.
    /// Reserved, must be zero — wire ABI must not drift.
    #[doc(hidden)]
    pub _pad0: [u8; 2],
    /// Top-left x (normalized 0..1).
    pub x: f32,
    /// Top-left y (normalized 0..1).
    pub y: f32,
    /// Width (normalized 0..1).
    pub w: f32,
    /// Height (normalized 0..1).
    pub h: f32,
    /// Null-terminated target component name.
    /// Empty = broadcast to all inference components.
    pub target_name: [u8; 32],
    /// For BED mode: f32 base width in native-endian bytes.
    /// Access via [`RoiCommandV1::base_width`] / [`RoiCommandV1::set_base_width`].
    /// Reserved (zero) for all other modes — wire ABI must not drift.
    #[doc(hidden)]
    pub _pad1: [u8; 4],
}
const _ROICMD_SZ: [(); 64] = [(); core::mem::size_of::<RoiCommandV1>()];

impl RoiCommandV1 {
    pub const FULL: u8 = 0;
    pub const CENTER_SQUARE: u8 = 1;
    pub const RECT: u8 = 2;
    pub const BED: u8 = 3;

    pub const CURRENT_SCHEMA_VERSION: u32 = 1;

    /// For BED mode: the base width (bottom edge, wider by perspective).
    /// Packed into _pad1[0..4] as native-endian f32.
    pub fn base_width(&self) -> f32 {
        f32::from_ne_bytes([self._pad1[0], self._pad1[1], self._pad1[2], self._pad1[3]])
    }

    /// For BED mode: set the base width into _pad1.
    pub fn set_base_width(&mut self, w: f32) {
        self._pad1 = w.to_ne_bytes();
    }
}

impl crate::SchemaVersioned for RoiCommandV1 {
    const CURRENT_SCHEMA_VERSION: u32 = Self::CURRENT_SCHEMA_VERSION;
    fn schema_version(&self) -> u32 {
        self.schema_version as u32
    }
}

// Iceoryx2 ZeroCopySend handled by unsafe_impl_shm_send! macro (ADR-001).
unsafe_impl_shm_send!(RoiCommandV1);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout() {
        assert_eq!(
            core::mem::size_of::<RoiCommandV1>(),
            64,
            "ABI BREAK: RoiCommandV1 size"
        );
    }

    #[test]
    fn is_pod() {
        let cmd = RoiCommandV1 {
            sequence: 1,
            schema_version: RoiCommandV1::CURRENT_SCHEMA_VERSION as u8,
            mode: RoiCommandV1::RECT,
            x: 0.1,
            y: 0.2,
            w: 0.5,
            h: 0.6,
            ..Default::default()
        };
        let bytes = bytemuck::bytes_of(&cmd);
        let roundtrip: &RoiCommandV1 = bytemuck::from_bytes(bytes);
        assert_eq!(roundtrip.sequence, 1);
        assert_eq!(roundtrip.mode, RoiCommandV1::RECT);
        assert!((roundtrip.x - 0.1).abs() < 0.001);
        assert!((roundtrip.h - 0.6).abs() < 0.001);
    }

    #[test]
    fn mode_constants() {
        assert_eq!(RoiCommandV1::FULL, 0);
        assert_eq!(RoiCommandV1::CENTER_SQUARE, 1);
        assert_eq!(RoiCommandV1::RECT, 2);
        assert_eq!(RoiCommandV1::BED, 3);
    }

    #[test]
    fn base_width_round_trip() {
        let mut cmd: RoiCommandV1 = Default::default();
        assert!((cmd.base_width() - 0.0).abs() < 0.001);
        cmd.set_base_width(0.75);
        assert!((cmd.base_width() - 0.75).abs() < 0.001);
        // ensure _pad1 was actually mutated
        assert!(cmd._pad1[0] != 0 || cmd._pad1[1] != 0 || cmd._pad1[2] != 0 || cmd._pad1[3] != 0);
    }

    #[test]
    fn bed_layout_unchanged() {
        // BED reuses _pad1[0..4] — struct size and field offsets must NOT change.
        assert_eq!(core::mem::size_of::<RoiCommandV1>(), 64);
        assert_eq!(core::mem::offset_of!(RoiCommandV1, _pad1), 60);
    }
}
