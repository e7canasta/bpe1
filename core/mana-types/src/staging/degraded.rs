//! Degradation signal for /Health/degraded
//! ======================================================================
//!
//! DegradedV1 is the "fail-visible" contract: any component that detects
//! internal degradation emits one of these on {prefix}/Health/degraded.
//! Consumers (recorder, dashboard, SIEM) treat presence of a DegradedV1
//! as evidence the system is NOT operating at full safety margin.
//!
//! Unlike AlarmV1 (which requires operator acknowledgement), DegradedV1
//! is a fire-and-forget broadcast — each emission replaces the previous
//! state for that source. The absence of DegradedV1 IS the healthy signal.
//!
//! Byte order: host-endian (single-host SHM, ICEORYX2 IPC).

// ── Layout ───────────────────────────────────────────────
//   offset   0: timestamp_ns: i64      (8 bytes)   -- wall clock
//   offset   8: source_id: [u8; 32]    (32 bytes)  -- component name
//   offset  40: schema_version: u32    (4 bytes)   -- wire ABI version
//   offset  44: reason: u32            (4 bytes)   -- stable reason code
//   offset  48: severity: u8           (1 byte)    -- 0=info 1=degraded 2=critical
//   offset  49: _pad: [u8; 3]          (3 bytes)   -- align detail to 4
//   offset  52: detail: [u8; 128]      (128 bytes) -- human-readable
//   offset 180: _trailing_pad: [u8; 4] (4 bytes)   -- align struct to 8
//   offset 184: end of struct
//
// Total size: 184 bytes (aligned to 8).

use bytemuck::Zeroable;

/// Current wire schema version. Bump on layout change.
pub const DEGRADED_CURRENT_SCHEMA_VERSION: u32 = 1;

/// Maximum detail message length in bytes (UTF-8).
pub const DEGRADED_DETAIL_MAX: usize = 128;

/// Stable reason codes so consumers can dispatch without string-parsing.
pub mod reason {
    /// A signal has not been updated within its freshness window (FMEA-018).
    pub const STALE_SIGNAL: u32 = 1;
    /// A ring buffer or channel overflowed in the clinical path (FMEA-017).
    pub const DRAIN_OVERFLOW: u32 = 2;
    /// Wire-ABI skew detected at startup — child and launcher mismatched.
    pub const WIRE_ABI_SKEW: u32 = 3;
    /// Configuration failed validation at load time (FMEA-014).
    pub const CONFIG_INVALID: u32 = 4;
    /// Zone name referenced in config does not exist (FMEA-009).
    pub const ZONE_INVALID: u32 = 5;
    /// dt=0 cycle detected in the clinical state machine (FMEA-024).
    pub const DT_ZERO: u32 = 6;
    /// Clinical state has not been recalculated within the watchdog window (FMEA-021).
    pub const STATE_STALE: u32 = 7;
    /// Process is still alive but not ready — internal preconditions not met.
    pub const NOT_READY: u32 = 8;
    /// Manual operator trigger (calibration event, test mode, etc.).
    pub const OPERATOR: u32 = 9;
    /// Disk filesystem below minimum headroom — evidence sacrificed first.
    pub const DISK_LOW: u32 = 10;
    /// Artifact retention pruning executed — oldest files removed.
    pub const DISK_RETENTION_PRUNE: u32 = 11;
}

#[derive(Copy, Clone, Debug, Zeroable)]
#[repr(C)]
pub struct DegradedV1 {
    pub timestamp_ns: i64,
    pub source_id: [u8; 32],
    pub schema_version: u32,
    pub reason: u32,
    pub severity: u8,
    /// Padding — zero on the wire.
    #[doc(hidden)]
    pub _pad: [u8; 3],
    pub detail: [u8; DEGRADED_DETAIL_MAX],
    /// Padding — zero on the wire.
    #[doc(hidden)]
    pub _trailing_pad: [u8; 4],
}

// SAFETY: DegradedV1 is #[repr(C)] with only primitive fields — safe for SHM.
// Iceoryx2 ZeroCopySend handled by unsafe_impl_shm_send! macro.
unsafe_impl_shm_send!(DegradedV1, pod);

const _SZ: [(); 184] = [(); core::mem::size_of::<DegradedV1>()];

const _: () = assert!(
    core::mem::offset_of!(DegradedV1, schema_version) == 40,
    "ABI BREAK: schema_version must stay at offset 40"
);

/// Compile-time tripwire coupling version to wire size.
const _: () = assert!(
    match DEGRADED_CURRENT_SCHEMA_VERSION {
        1 => core::mem::size_of::<DegradedV1>() == 184,
        _ => false,
    },
    "DEGRADED_CURRENT_SCHEMA_VERSION ⇔ wire-size coupling violated"
);

impl Default for DegradedV1 {
    fn default() -> Self {
        Self {
            timestamp_ns: 0,
            source_id: [0u8; 32],
            schema_version: DEGRADED_CURRENT_SCHEMA_VERSION,
            reason: 0,
            severity: 0,
            _pad: [0u8; 3],
            detail: [0u8; DEGRADED_DETAIL_MAX],
            _trailing_pad: [0u8; 4],
        }
    }
}

impl crate::SchemaVersioned for DegradedV1 {
    const CURRENT_SCHEMA_VERSION: u32 = DEGRADED_CURRENT_SCHEMA_VERSION;
    fn schema_version(&self) -> u32 {
        self.schema_version
    }
}

impl DegradedV1 {
    /// Build a degradation signal from its fields. `detail` is truncated to
    /// [`DEGRADED_DETAIL_MAX`] bytes.
    pub fn new(source_id: &str, reason: u32, severity: u8, detail: &str) -> Self {
        let mut sid = [0u8; 32];
        let src_bytes = source_id.as_bytes();
        let len = src_bytes.len().min(31);
        sid[..len].copy_from_slice(&src_bytes[..len]);

        let mut det = [0u8; DEGRADED_DETAIL_MAX];
        let dbytes = detail.as_bytes();
        let dlen = dbytes.len().min(DEGRADED_DETAIL_MAX);
        det[..dlen].copy_from_slice(&dbytes[..dlen]);

        Self {
            timestamp_ns: crate::now_ns(),
            source_id: sid,
            schema_version: DEGRADED_CURRENT_SCHEMA_VERSION,
            reason,
            severity,
            _pad: [0u8; 3],
            detail: det,
            _trailing_pad: [0u8; 4],
        }
    }

    pub fn source_id_str(&self) -> &str {
        let end = self.source_id.iter().position(|&b| b == 0).unwrap_or(32);
        core::str::from_utf8(&self.source_id[..end]).unwrap_or("<invalid>")
    }

    pub fn detail_str(&self) -> &str {
        let end = self
            .detail
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(DEGRADED_DETAIL_MAX);
        core::str::from_utf8(&self.detail[..end]).unwrap_or("<invalid>")
    }
}

#[cfg(feature = "std")]
use std::sync::LazyLock;

/// Human-readable wire-ABI identity.
#[cfg(feature = "std")]
static DEGRADED_WIRE_ABI_CACHE: LazyLock<String> = LazyLock::new(|| {
    format!(
        "degraded wire v{} (DegradedV1 {}B)",
        DEGRADED_CURRENT_SCHEMA_VERSION,
        core::mem::size_of::<DegradedV1>(),
    )
});

/// Returns the cached wire-ABI identity as a `&'static str`.
#[cfg(feature = "std")]
pub fn degraded_wire_abi() -> &'static str {
    &DEGRADED_WIRE_ABI_CACHE
}

#[cfg(not(feature = "std"))]
pub fn degraded_wire_abi() -> &'static str {
    "degraded wire (ABI identity not built in no_std)"
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    #[test]
    fn layout_size_and_align() {
        assert_eq!(std::mem::size_of::<DegradedV1>(), 184);
        assert_eq!(std::mem::align_of::<DegradedV1>(), 8);
    }

    #[test]
    fn offsets_degraded_v1() {
        let d = DegradedV1::default();
        let p = &d as *const DegradedV1;

        fn off<T>(ptr: *const DegradedV1, f: *const T) -> usize {
            (f as usize).wrapping_sub(ptr as usize)
        }
        assert_eq!(off(p, &d.timestamp_ns as *const i64), 0);
        assert_eq!(off(p, &d.source_id as *const [u8; 32]), 8);
        assert_eq!(off(p, &d.schema_version as *const u32), 40);
        assert_eq!(off(p, &d.reason as *const u32), 44);
        assert_eq!(off(p, &d.severity as *const u8), 48);
        assert_eq!(off(p, &d.detail as *const [u8; 128]), 52);
    }

    #[test]
    fn new_stores_fields() {
        let d = DegradedV1::new("test-comp", reason::STALE_SIGNAL, 1, "signal is old");
        assert_eq!(d.reason, reason::STALE_SIGNAL);
        assert_eq!(d.severity, 1);
        assert!(d.detail_str().contains("signal is old"));
        assert!(d.source_id_str().contains("test-comp"));
    }

    #[test]
    fn new_truncates_long_detail() {
        let long = "x".repeat(200);
        let d = DegradedV1::new("src", 1, 2, &long);
        let dlen = d
            .detail
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(DEGRADED_DETAIL_MAX);
        assert!(dlen <= DEGRADED_DETAIL_MAX);
    }

    #[test]
    fn code_constants_stable() {
        assert_eq!(reason::STALE_SIGNAL, 1);
        assert_eq!(reason::DRAIN_OVERFLOW, 2);
        assert_eq!(reason::WIRE_ABI_SKEW, 3);
        assert_eq!(reason::CONFIG_INVALID, 4);
        assert_eq!(reason::ZONE_INVALID, 5);
        assert_eq!(reason::DT_ZERO, 6);
        assert_eq!(reason::STATE_STALE, 7);
        assert_eq!(reason::NOT_READY, 8);
        assert_eq!(reason::OPERATOR, 9);
    }
}
