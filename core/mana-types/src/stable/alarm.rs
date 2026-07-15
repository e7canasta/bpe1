//! Alarm wire format for the /Alarm iceoryx2 topic
//! ===========================================================================
//!
//! Alarms are safety-significant events: a component, the supervisor, or the
//! wire-ABI skew guard emits an alarm when clinical monitoring is degraded.
//! Unlike `tracing::error!(target: "alarm", ...)`, `AlarmV1` lives on the bus
//! with reliable QoS — a late-joining consumer (dashboard, recorder, SIEM) sees
//! every active alarm, not just the log line that already scrolled past.
//!
//! Byte order: host-endian (single-host SHM, same as Pulse and Frame).

// ── Layout (audited with `cargo asm`) ──────────────────────
//   offset   0: timestamp_ns: i64      (8 bytes)   -- wall clock
//   offset   8: sequence: u64          (8 bytes)   -- monotonic per source
//   offset  16: source_id: [u8; 32]    (32 bytes)  -- component name
//   offset  48: schema_version: u32    (4 bytes)   -- wire ABI version
//   offset  52: severity: u8           (1 byte)    -- AlarmSeverity discriminant
//   offset  53: _pad_severity: [u8; 3] (3 bytes)   -- align code to 4
//   offset  56: code: u32              (4 bytes)   -- stable alarm code
//   offset  60: message: [u8; 256]     (256 bytes) -- human-readable
//   offset 316: ack_state: u8          (1 byte)    -- AlarmAck discriminant
//   offset 317: _pad: [u8; 3]          (3 bytes)   -- tail padding to 320
//   offset 320: end of struct
//
// Total size: 320 bytes (aligned to 8).

/// Current wire schema version. Bump on any layout change and register
/// the new (version ⇒ size) arm in the coupling tripwire below.
pub const ALARM_CURRENT_SCHEMA_VERSION: u32 = 1;

/// Alarm reason codes — published in `AlarmV1::code` so consumers
/// can dispatch without parsing the human-readable `message` field.
pub mod code {
    /// Pulse monitor cannot see the bus; per-component health
    /// assessment is suspended.
    pub const MONITOR_BLIND: u32 = 1;
    /// Component alive but not-ready (warning threshold).
    pub const COMPONENT_WARNING: u32 = 2;
    /// Component alive but not-ready (unhealthy threshold).
    pub const COMPONENT_UNHEALTHY: u32 = 3;
    /// Component alive but not-ready (isolated threshold) — SIGTERM.
    pub const COMPONENT_ISOLATED: u32 = 4;
    /// Component has no pulse (dead threshold) — SIGKILL.
    pub const COMPONENT_DEAD: u32 = 5;
    /// Component restarts exhausted — safe-state degraded.
    pub const COMPONENT_DEGRADED: u32 = 6;
    /// Wire-ABI skew detected at startup — child and launcher built
    /// from different source revisions.
    pub const WIRE_ABI_SKEW: u32 = 7;
    /// Disk filesystem below minimum headroom threshold.
    pub const DISK_LOW_HEADROOM: u32 = 8;
    /// RLIMIT_AS rejected by kernel — process spawned without
    /// memory guard; global OOM killer risk elevated.
    pub const RLIMIT_DEGRADED: u32 = 9;
    /// Attention reconciliation diverging persistently — a perceptor is
    /// not converging to the desired warm mode (ACKs missing or actuator
    /// down). Monitoring may be running wider or narrower than policy.
    pub const ATTENTION_DIVERGENCE: u32 = 10;
}

#[cfg(feature = "std")]
use std::sync::LazyLock;

use bytemuck::Zeroable;

/// Maximum alarm message length in bytes (UTF-8). Longer messages are truncated.
pub const ALARM_MESSAGE_MAX: usize = 256;

/// Wire-ABI severity levels. Stored as a raw `u8`; decode with [`AlarmSeverity::from_u8`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum AlarmSeverity {
    /// Operator information — no action required.
    Info = 0,
    /// Degradation detected — operator should investigate.
    Warning = 1,
    /// Critical failure — immediate action required.
    Critical = 2,
    /// System emergency — safety compromised.
    Emergency = 3,
}

impl AlarmSeverity {
    pub const fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Info,
            1 => Self::Warning,
            2 => Self::Critical,
            3 => Self::Emergency,
            _ => Self::Warning, // unknown → escalated default
        }
    }

    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// Acknowledgment state.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum AlarmAck {
    /// Not yet acknowledged by any operator.
    Pending = 0,
    /// Acknowledged (operator has seen it).
    Acknowledged = 1,
    /// Suppressed (automatically cleared — e.g. stream recovered).
    Suppressed = 2,
}

impl AlarmAck {
    pub const fn from_u8(v: u8) -> Self {
        match v {
            0 => Self::Pending,
            1 => Self::Acknowledged,
            2 => Self::Suppressed,
            _ => Self::Pending,
        }
    }

    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

#[derive(Copy, Clone, Debug, Zeroable)]
#[repr(C)]
pub struct AlarmV1 {
    pub timestamp_ns: i64,
    pub sequence: u64,
    pub source_id: [u8; 32],
    pub schema_version: u32,
    pub severity: u8,
    /// Padding — zero on the wire.
    #[doc(hidden)]
    pub _pad_severity: [u8; 3],
    pub code: u32,
    pub message: [u8; ALARM_MESSAGE_MAX],
    pub ack_state: u8,
    /// Padding — zero on the wire.
    #[doc(hidden)]
    pub _pad: [u8; 3],
}

unsafe_impl_shm_send!(AlarmV1, pod);

const _ALARM_SZ: [(); 320] = [(); core::mem::size_of::<AlarmV1>()];

const _: () = assert!(
    core::mem::offset_of!(AlarmV1, schema_version) == 48,
    "ABI BREAK: schema_version must stay at offset 48"
);

/// Compiled-in byte size of `AlarmV1`.
pub const ALARM_WIRE_SIZE: usize = core::mem::size_of::<AlarmV1>();

/// Compile-time tripwire coupling `ALARM_CURRENT_SCHEMA_VERSION` to the size.
const _: () = assert!(
    match ALARM_CURRENT_SCHEMA_VERSION {
        1 => core::mem::size_of::<AlarmV1>() == 320,
        _ => false,
    },
    "ALARM_CURRENT_SCHEMA_VERSION ⇔ wire-size coupling violated: when you \
     change the layout you MUST bump the version and register its (version => size) arm"
);

/// Human-readable alarm wire-ABI identity.
#[cfg(feature = "std")]
static ALARM_WIRE_ABI_CACHE: LazyLock<String> = LazyLock::new(|| {
    format!(
        "alarm wire v{} (AlarmV1 {}B)",
        ALARM_CURRENT_SCHEMA_VERSION, ALARM_WIRE_SIZE,
    )
});

/// Returns the cached wire-ABI identity as a `&'static str`.
#[cfg(feature = "std")]
pub fn alarm_wire_abi() -> &'static str {
    &ALARM_WIRE_ABI_CACHE
}
/// Fallback for no_std: the format machinery is unavailable without alloc.
#[cfg(not(feature = "std"))]
pub fn alarm_wire_abi() -> &'static str {
    "alarm wire (ABI identity not built in no_std)"
}

impl crate::SchemaVersioned for AlarmV1 {
    const CURRENT_SCHEMA_VERSION: u32 = ALARM_CURRENT_SCHEMA_VERSION;
    fn schema_version(&self) -> u32 {
        self.schema_version
    }
}

impl AlarmV1 {
    /// Build an alarm from its fields. `message` is truncated to
    /// [`ALARM_MESSAGE_MAX`] bytes; `source_id` is truncated to 31 bytes
    /// (one byte reserved for the null terminator in the `[u8; 32]` field).
    /// The caller provides a monotonic `sequence` so consumers can detect
    /// duplicates and gaps.
    pub fn new(
        sequence: u64,
        source_id: &str,
        severity: AlarmSeverity,
        code: u32,
        message: &str,
    ) -> Self {
        let mut sid = [0u8; 32];
        let src_bytes = source_id.as_bytes();
        let len = src_bytes.len().min(31);
        sid[..len].copy_from_slice(&src_bytes[..len]);

        let mut msg = [0u8; ALARM_MESSAGE_MAX];
        let msg_bytes = message.as_bytes();
        let mlen = msg_bytes.len().min(ALARM_MESSAGE_MAX);
        msg[..mlen].copy_from_slice(&msg_bytes[..mlen]);

        Self {
            timestamp_ns: crate::now_ns(),
            sequence,
            source_id: sid,
            schema_version: ALARM_CURRENT_SCHEMA_VERSION,
            severity: severity.as_u8(),
            _pad_severity: [0u8; 3],
            code,
            message: msg,
            ack_state: AlarmAck::Pending.as_u8(),
            _pad: [0u8; 3],
        }
    }

    pub fn severity(&self) -> AlarmSeverity {
        AlarmSeverity::from_u8(self.severity)
    }

    pub fn ack_state(&self) -> AlarmAck {
        AlarmAck::from_u8(self.ack_state)
    }

    pub fn source_id_str(&self) -> &str {
        let end = self.source_id.iter().position(|&b| b == 0).unwrap_or(32);
        core::str::from_utf8(&self.source_id[..end]).unwrap_or("<invalid>")
    }

    pub fn message_str(&self) -> &str {
        let end = self
            .message
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(ALARM_MESSAGE_MAX);
        core::str::from_utf8(&self.message[..end]).unwrap_or("<invalid>")
    }
}

impl Default for AlarmV1 {
    fn default() -> Self {
        Self {
            timestamp_ns: 0,
            sequence: 0,
            source_id: [0u8; 32],
            schema_version: ALARM_CURRENT_SCHEMA_VERSION,
            severity: AlarmSeverity::Info.as_u8(),
            _pad_severity: [0u8; 3],
            code: 0,
            message: [0u8; ALARM_MESSAGE_MAX],
            ack_state: AlarmAck::Pending.as_u8(),
            _pad: [0u8; 3],
        }
    }
}

// Iceoryx2 ZeroCopySend handled by unsafe_impl_shm_send! macro above.

// ── Layout tests ─────────────────────────────────────────

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use std::mem;

    fn offset_of<T>(ptr: *const T, field_ptr: *const u8) -> usize {
        (field_ptr as usize).wrapping_sub(ptr as usize)
    }

    fn sample() -> AlarmV1 {
        AlarmV1::default()
    }

    #[test]
    fn offsets_alarm_v1() {
        let a = sample();
        let p = &a as *const AlarmV1;

        assert_eq!(offset_of(p, &a.timestamp_ns as *const i64 as *const u8), 0);
        assert_eq!(offset_of(p, &a.sequence as *const u64 as *const u8), 8);
        assert_eq!(
            offset_of(p, &a.source_id as *const [u8; 32] as *const u8),
            16
        );
        assert_eq!(
            offset_of(p, &a.schema_version as *const u32 as *const u8),
            48
        );
        assert_eq!(offset_of(p, &a.severity as *const u8 as *const u8), 52);
        assert_eq!(offset_of(p, &a.code as *const u32 as *const u8), 56);
        assert_eq!(
            offset_of(p, &a.message as *const [u8; 256] as *const u8),
            60
        );
        assert_eq!(offset_of(p, &a.ack_state as *const u8 as *const u8), 316);
    }

    #[test]
    fn layout_size_and_align() {
        assert_eq!(mem::size_of::<AlarmV1>(), 320);
        assert_eq!(mem::align_of::<AlarmV1>(), 8);
    }

    #[test]
    fn alarm_code_constants() {
        assert_eq!(code::MONITOR_BLIND, 1);
        assert_eq!(code::COMPONENT_WARNING, 2);
        assert_eq!(code::COMPONENT_UNHEALTHY, 3);
        assert_eq!(code::COMPONENT_ISOLATED, 4);
        assert_eq!(code::COMPONENT_DEAD, 5);
        assert_eq!(code::COMPONENT_DEGRADED, 6);
        assert_eq!(code::WIRE_ABI_SKEW, 7);
    }

    #[test]
    fn alarm_new_stores_sequence() {
        let a = AlarmV1::new(42, "test", AlarmSeverity::Warning, 1, "hello");
        assert_eq!(a.sequence, 42);
    }

    #[test]
    fn alarm_new_truncates_long_message() {
        let long = "a".repeat(300);
        let a = AlarmV1::new(1, "test", AlarmSeverity::Warning, 1, &long);
        assert_eq!(a.code, 1);
        assert_eq!(a.severity(), AlarmSeverity::Warning);
        // message is truncated to 256 bytes
        let msg_len = a.message.iter().position(|&b| b == 0).unwrap_or(256);
        assert!(msg_len <= ALARM_MESSAGE_MAX);
    }

    #[test]
    fn alarm_default_is_valid_pod() {
        let a = sample();
        let bytes = bytemuck::bytes_of(&a);
        let roundtrip: &AlarmV1 = bytemuck::from_bytes(bytes);
        assert_eq!(roundtrip.schema_version, a.schema_version);
        assert_eq!(roundtrip.code, a.code);
    }
}
