//! Attention desired-state wire format for the /AttentionStatus topic
//! ===========================================================================
//!
//! mana-attention publishes its reconciliation status once per tick so an
//! operator surface (`mana-ctl attention`) can render the
//! deseado/asumido/vivo table without re-deriving policy — the same
//! observability contract `profiles` gives for processes (ADR-016 D2;
//! sprint C2.2 AC "publica su desired state").
//!
//! Byte order: host-endian (single-host SHM, same as Pulse and Ctl).

// ── Layout (kept in lockstep with tests/layout_frozen.rs) ──────
//   offset    0: timestamp_ns: i64          (8 bytes)   -- wall clock
//   offset    8: schema_version: u8         (1 byte)    -- wire ABI version
//   offset    9: committed: u8              (1 byte)    -- hysteresis committed?
//   offset   10: fail_open: u8              (1 byte)    -- all-on fail-open active?
//   offset   11: clinical_state: u8         (1 byte)    -- discriminant; 255 = unknown
//   offset   12: desired_count: u8          (1 byte)    -- entries used in `desired`
//   offset   13: assumed_count: u8          (1 byte)    -- entries used in `assumed`
//   offset   14: _pad: [u8; 2]              (2 bytes)   -- align to 16
//   offset   16: desired: [[u8; 32]; 16]    (512 bytes) -- NUL-terminated names
//   offset  528: assumed: [[u8; 32]; 16]    (512 bytes) -- NUL-terminated names
//   offset 1040: end of struct
//
// Total size: 1040 bytes (aligned to 8).

/// Current wire schema version. Bump on any layout change.
pub const ATTENTION_STATUS_CURRENT_SCHEMA_VERSION: u8 = 1;

/// Max perceptor names carried per set per status sample. A policy larger
/// than this is truncated on the wire (and warned at the publisher) — 16 is
/// double today's whole perceptor inventory.
pub const ATTENTION_STATUS_MAX_NAMES: usize = 16;

/// Sentinel for `clinical_state` when no state has been received.
pub const ATTENTION_STATE_UNKNOWN: u8 = u8::MAX;

/// Reconciliation status published by mana-attention on
/// `{prefix}/AttentionStatus`, once per reconcile tick.
///
/// Carries both halves of the reconcile: `desired` (what the policy wants
/// active for the current clinical state) and `assumed` (what attention
/// believes is active, confirmed via CtlReply ACKs — D-027). The consumer
/// joins liveness from `/Pulse` itself; putting it here would duplicate a
/// source of truth.
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct AttentionStatusV1 {
    /// Wall-clock timestamp of the tick that produced this status.
    pub timestamp_ns: i64,
    /// Wire schema version (currently 1).
    pub schema_version: u8,
    /// 1 if the desired set is committed (hysteresis settled), 0 while a
    /// pending set waits out `grace_secs`.
    pub committed: u8,
    /// 1 if the fail-open all-on path is active (ClinicalState absent,
    /// stale, or unmapped) — the desired set below is the full universe.
    pub fail_open: u8,
    /// Last `ClinicalState` discriminant seen; [`ATTENTION_STATE_UNKNOWN`]
    /// before the first state arrives.
    pub clinical_state: u8,
    /// Number of valid entries in `desired`.
    pub desired_count: u8,
    /// Number of valid entries in `assumed`.
    pub assumed_count: u8,
    #[doc(hidden)]
    pub _pad: [u8; 2],
    /// Desired-active perceptor names, NUL-terminated (uapi convention:
    /// byte 31 is always `\0`). Entries beyond `desired_count` are zeroed.
    pub desired: [[u8; 32]; ATTENTION_STATUS_MAX_NAMES],
    /// Assumed-active perceptor names (confirmed via CtlReply ACK, D-027),
    /// same encoding as `desired`.
    pub assumed: [[u8; 32]; ATTENTION_STATUS_MAX_NAMES],
}

impl Default for AttentionStatusV1 {
    fn default() -> Self {
        bytemuck::Zeroable::zeroed()
    }
}

fn fill_names(
    out: &mut [[u8; 32]; ATTENTION_STATUS_MAX_NAMES],
    names: impl Iterator<Item = impl AsRef<str>>,
) -> u8 {
    let mut count: u8 = 0;
    for name in names {
        let idx = count as usize;
        if idx >= ATTENTION_STATUS_MAX_NAMES {
            break;
        }
        let bytes = name.as_ref().as_bytes();
        let len = bytes.len().min(31);
        out[idx][..len].copy_from_slice(&bytes[..len]);
        count += 1;
    }
    count
}

fn iter_names(
    raw: &[[u8; 32]; ATTENTION_STATUS_MAX_NAMES],
    count: u8,
) -> impl Iterator<Item = &str> {
    raw[..count as usize].iter().map(|raw| {
        let end = raw.iter().position(|&b| b == 0).unwrap_or(32);
        core::str::from_utf8(&raw[..end]).unwrap_or("<invalid>")
    })
}

impl AttentionStatusV1 {
    /// Build a status sample. Entries beyond
    /// [`ATTENTION_STATUS_MAX_NAMES`] are dropped (caller warns); names are
    /// truncated to 31 bytes so byte 31 stays `\0`.
    pub fn new(
        timestamp_ns: i64,
        committed: bool,
        fail_open: bool,
        clinical_state: u8,
        desired_names: impl Iterator<Item = impl AsRef<str>>,
        assumed_names: impl Iterator<Item = impl AsRef<str>>,
    ) -> Self {
        let mut s = Self {
            timestamp_ns,
            schema_version: ATTENTION_STATUS_CURRENT_SCHEMA_VERSION,
            committed: u8::from(committed),
            fail_open: u8::from(fail_open),
            clinical_state,
            desired_count: 0,
            assumed_count: 0,
            _pad: [0u8; 2],
            desired: [[0u8; 32]; ATTENTION_STATUS_MAX_NAMES],
            assumed: [[0u8; 32]; ATTENTION_STATUS_MAX_NAMES],
        };
        s.desired_count = fill_names(&mut s.desired, desired_names);
        s.assumed_count = fill_names(&mut s.assumed, assumed_names);
        s
    }

    /// Iterate the valid desired names.
    pub fn desired_names(&self) -> impl Iterator<Item = &str> {
        iter_names(&self.desired, self.desired_count)
    }

    /// Iterate the valid assumed-active names.
    pub fn assumed_names(&self) -> impl Iterator<Item = &str> {
        iter_names(&self.assumed, self.assumed_count)
    }
}

impl crate::SchemaVersioned for AttentionStatusV1 {
    const CURRENT_SCHEMA_VERSION: u32 = ATTENTION_STATUS_CURRENT_SCHEMA_VERSION as u32;
    fn schema_version(&self) -> u32 {
        self.schema_version as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_names() {
        let status = AttentionStatusV1::new(
            42,
            true,
            false,
            2,
            ["occupancy", "pose"].iter(),
            ["occupancy"].iter(),
        );
        assert_eq!(status.desired_count, 2);
        assert_eq!(status.assumed_count, 1);
        let names: Vec<&str> = status.desired_names().collect();
        assert_eq!(names, vec!["occupancy", "pose"]);
        let assumed: Vec<&str> = status.assumed_names().collect();
        assert_eq!(assumed, vec!["occupancy"]);
        assert_eq!(status.committed, 1);
        assert_eq!(status.fail_open, 0);
    }

    #[test]
    fn overflow_truncates_at_max() {
        let many: Vec<String> = (0..20).map(|i| format!("p{i}")).collect();
        let status = AttentionStatusV1::new(
            0,
            false,
            true,
            ATTENTION_STATE_UNKNOWN,
            many.iter(),
            std::iter::empty::<&str>(),
        );
        assert_eq!(status.desired_count as usize, ATTENTION_STATUS_MAX_NAMES);
        assert_eq!(status.assumed_count, 0);
    }

    #[test]
    fn long_name_keeps_nul_terminator() {
        let long = "x".repeat(64);
        let status = AttentionStatusV1::new(
            0,
            true,
            false,
            0,
            [long.as_str()].iter(),
            std::iter::empty::<&str>(),
        );
        assert_eq!(status.desired[0][31], 0, "byte 31 must stay NUL");
        assert_eq!(status.desired_names().next().unwrap().len(), 31);
    }
}
