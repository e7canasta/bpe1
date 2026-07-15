//! ClinicalStateV1: workflow state wire format
//! ==============================================================================
//!
//! Published on "{prefix}/ClinicalState" by the clinical workflow node (R2 EPIC-C).
//! This is the choreography anchor: perceptors self-gate on it, world1 consolidates
//! it. The workflow owns state, not control — it publishes, never orquestrates.

use crate::clinical_signal::{CaptureMonoNs, Provenance, SignalKind, WallNs, TRACK_ID_AGGREGATE};

// ── Clinical state discriminant ──────────────────────────────

/// Clinical workflow state. Append-only — new states added at the end.
/// `#[repr(u8)]` for compact wire encoding.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
#[non_exhaustive]
pub enum ClinicalState {
    /// No subject monitored; workflow is idle.
    Idle = 0,
    /// Subject is being monitored (at least one person present).
    Monitoring = 1,
    /// Subject is attempting to exit the bed.
    ExitAttempt = 2,
    /// Subject left the bed / room is empty.
    Empty = 3,
}

unsafe_impl_shm_send!(ClinicalState, pod_zeroable);

impl ClinicalState {
    #[must_use]
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Idle),
            1 => Some(Self::Monitoring),
            2 => Some(Self::ExitAttempt),
            3 => Some(Self::Empty),
            _ => None,
        }
    }

    #[must_use]
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    /// Parse a ClinicalState from its lowercase string representation.
    /// Returns `None` for unknown strings (including empty/whitespace-only).
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "idle" => Some(Self::Idle),
            "monitoring" => Some(Self::Monitoring),
            "exit_attempt" => Some(Self::ExitAttempt),
            "empty" => Some(Self::Empty),
            _ => None,
        }
    }

    pub fn display(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Monitoring => "monitoring",
            Self::ExitAttempt => "exit_attempt",
            Self::Empty => "empty",
            #[allow(unreachable_patterns)]
            _ => "unknown",
        }
    }
}

// ── ClinicalStateV1 ─────────────────────────────────────────

/// Clinical workflow state published on `{prefix}/ClinicalState`.
///
/// ## Layout (96 bytes)
///   offset  0: schema_version: u32       (4)
///   offset  4: state: ClinicalState       (1, #[repr(u8)])
///   offset  5: _pad: [u8; 1]              (1 — pad to SignalKind)
///   offset  6: trigger_signal_kind: SignalKind (2, #[repr(u16)])
///   offset  8: track_id: u64              (8)
///   offset 16: capture_mono_ns: i64       (8)
///   offset 24: wall_ns: i64               (8)
///   offset 32: transition_wall_ns: i64    (8)
///   offset 40: transition_capture_ns: i64 (8)
///   offset 48: prev_state: ClinicalState  (1)
///   offset 49: _pad2: [u8; 3]             (3 — pad to u32 alignment)
///   offset 52: trigger_provenance: Provenance (40)
///   offset 92: _pad3: [u8; 4]             (4 — fill to 96)
///
/// Total: 96 bytes.
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct ClinicalStateV1 {
    pub schema_version: u32,
    pub state: ClinicalState,
    #[doc(hidden)]
    pub _pad: [u8; 1],
    /// Signal kind that triggered this clinical state transition.
    /// `SignalKind::Occupancy` combined with zeroed `trigger_provenance`
    /// (producer_id == [0u8; 16]) is the sentinel for "no signal provenance"
    /// (e.g. scene-mode tick, reconfigure). world1 detects this sentinel and
    /// treats the transition as non-attributable to a specific signal.
    pub trigger_signal_kind: SignalKind,
    /// Subject track_id (world0). `TRACK_ID_AGGREGATE` for room-level state.
    pub track_id: u64,
    /// Capture timestamp — CLOCK_MONOTONIC since boot.
    pub capture_mono_ns: CaptureMonoNs,
    /// Wall-clock timestamp of this state publication.
    pub wall_ns: WallNs,
    /// Wall-clock timestamp of the transition that entered this state.
    pub transition_wall_ns: i64,
    /// Capture timestamp of the transition.
    pub transition_capture_ns: i64,
    /// Previous state before this transition.
    pub prev_state: ClinicalState,
    #[doc(hidden)]
    pub _pad2: [u8; 3],
    /// Provenance of the signal that triggered this clinical state transition.
    /// All-zeroes when no signal provenance (scene-mode tick or reconfigure).
    /// world1 uses this to close the audit chain end-to-end (EPIC-E/E-3).
    pub trigger_provenance: Provenance,
    #[doc(hidden)]
    pub _pad3: [u8; 4],
}
const _CS_ST_SZ: [(); 96] = [(); core::mem::size_of::<ClinicalStateV1>()];

const _: () = {
    assert!(core::mem::size_of::<ClinicalState>() == 1);
};

impl ClinicalStateV1 {
    pub const CURRENT_SCHEMA_VERSION: u32 = 2;

    /// Build a new clinical state publication.
    ///
    /// `trigger_signal_kind` and `trigger_provenance` identify the signal that
    /// triggered this state transition (EPIC-E/E-3 provenance chain). Pass
    /// `SignalKind::Occupancy` + zeroed `Provenance` for scene-mode ticks or
    /// reconfigure events where no individual signal is the trigger.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        state: ClinicalState,
        prev_state: ClinicalState,
        track_id: u64,
        capture_mono_ns: CaptureMonoNs,
        wall_ns: WallNs,
        transition_wall_ns: i64,
        transition_capture_ns: i64,
        trigger_signal_kind: SignalKind,
        trigger_provenance: Provenance,
    ) -> Self {
        Self {
            schema_version: Self::CURRENT_SCHEMA_VERSION,
            state,
            _pad: [0u8; 1],
            _pad2: [0u8; 3],
            _pad3: [0u8; 4],
            track_id,
            capture_mono_ns,
            wall_ns,
            transition_wall_ns,
            transition_capture_ns,
            prev_state,
            trigger_signal_kind,
            trigger_provenance,
        }
    }

    /// Decode a `ClinicalStateV1` from raw bytes and extract the `ClinicalState`.
    ///
    /// Returns `None` if:
    ///   - `bytes` is too short or misaligned (bytemuck decode failure)
    ///   - `schema_version != CURRENT_SCHEMA_VERSION` (forward-compat guard)
    ///
    /// Consolidates the bytemuck + schema check that was previously duplicated
    /// across all four perceptors. Callers handle the I/O (`receive_latest`)
    /// themselves so this remains dependency-free (no `mana-bus` import needed).
    pub fn decode_state(bytes: &[u8]) -> Option<ClinicalState> {
        let this: &Self = bytemuck::try_from_bytes(bytes).ok()?;
        if this.schema_version != Self::CURRENT_SCHEMA_VERSION {
            return None;
        }
        Some(this.state)
    }
}

impl Default for ClinicalStateV1 {
    fn default() -> Self {
        Self {
            schema_version: Self::CURRENT_SCHEMA_VERSION,
            state: ClinicalState::Idle,
            _pad: [0u8; 1],
            _pad2: [0u8; 3],
            _pad3: [0u8; 4],
            track_id: TRACK_ID_AGGREGATE,
            capture_mono_ns: CaptureMonoNs(0),
            wall_ns: WallNs(0),
            transition_wall_ns: 0,
            transition_capture_ns: 0,
            prev_state: ClinicalState::Idle,
            trigger_signal_kind: SignalKind::Occupancy,
            trigger_provenance: Provenance::default(),
        }
    }
}

impl crate::SchemaVersioned for ClinicalStateV1 {
    const CURRENT_SCHEMA_VERSION: u32 = Self::CURRENT_SCHEMA_VERSION;

    fn schema_version(&self) -> u32 {
        self.schema_version
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clinical_state_size_is_96() {
        assert_eq!(core::mem::size_of::<ClinicalStateV1>(), 96);
    }

    #[test]
    fn clinical_state_from_u8_round_trip() {
        for v in 0..=3u8 {
            let s = ClinicalState::from_u8(v).expect("known state");
            assert_eq!(s.to_u8(), v);
        }
    }

    #[test]
    fn clinical_state_from_u8_unknown() {
        assert_eq!(ClinicalState::from_u8(99), None);
    }

    #[test]
    fn default_is_idle() {
        let s = ClinicalStateV1::default();
        assert_eq!(s.state, ClinicalState::Idle);
        assert_eq!(s.schema_version, 2);
    }

    #[test]
    fn new_constructor_preserves_fields() {
        let s = ClinicalStateV1::new(
            ClinicalState::Monitoring,
            ClinicalState::Idle,
            42,
            CaptureMonoNs(1000),
            WallNs(2000),
            500,
            300,
            SignalKind::Occupancy,
            Provenance::default(),
        );
        assert_eq!(s.state, ClinicalState::Monitoring);
        assert_eq!(s.prev_state, ClinicalState::Idle);
        assert_eq!(s.track_id, 42);
        assert_eq!(s.wall_ns, WallNs(2000));
        assert_eq!(s.transition_wall_ns, 500);
    }

    #[test]
    fn clinical_state_parse_all_known() {
        assert_eq!(ClinicalState::parse("idle"), Some(ClinicalState::Idle));
        assert_eq!(
            ClinicalState::parse("monitoring"),
            Some(ClinicalState::Monitoring)
        );
        assert_eq!(
            ClinicalState::parse("exit_attempt"),
            Some(ClinicalState::ExitAttempt)
        );
        assert_eq!(ClinicalState::parse("empty"), Some(ClinicalState::Empty));
    }

    #[test]
    fn clinical_state_parse_unknown() {
        assert_eq!(ClinicalState::parse("walking"), None);
        assert_eq!(ClinicalState::parse(""), None);
    }

    #[test]
    fn decode_state_valid() {
        let s = ClinicalStateV1::new(
            ClinicalState::Monitoring,
            ClinicalState::Idle,
            0,
            CaptureMonoNs(1000),
            WallNs(2000),
            500,
            300,
            SignalKind::Occupancy,
            Provenance::default(),
        );
        let bytes = bytemuck::bytes_of(&s);
        assert_eq!(
            ClinicalStateV1::decode_state(bytes),
            Some(ClinicalState::Monitoring)
        );
    }

    #[test]
    fn decode_state_schema_mismatch_returns_none() {
        let mut s = ClinicalStateV1::new(
            ClinicalState::Monitoring,
            ClinicalState::Idle,
            0,
            CaptureMonoNs(1000),
            WallNs(2000),
            500,
            300,
            SignalKind::Occupancy,
            Provenance::default(),
        );
        s.schema_version = 99; // bogus
        let bytes = bytemuck::bytes_of(&s);
        assert_eq!(ClinicalStateV1::decode_state(bytes), None);
    }

    #[test]
    fn decode_state_short_bytes_returns_none() {
        let short = [0u8; 10];
        assert_eq!(ClinicalStateV1::decode_state(&short), None);
    }

    #[test]
    fn decode_state_empty_bytes_returns_none() {
        assert_eq!(ClinicalStateV1::decode_state(&[]), None);
    }

    #[test]
    fn provenance_roundtrip_preserves_trigger_info() {
        let prov = Provenance {
            producer_id: *b"pose-perceptor__",
            model_fingerprint: [0xabu8; 16],
            evidence_code: 1,
            _pad: 0,
        };
        let s = ClinicalStateV1::new(
            ClinicalState::ExitAttempt,
            ClinicalState::Monitoring,
            TRACK_ID_AGGREGATE,
            CaptureMonoNs(5000),
            WallNs(6000),
            6000,
            5000,
            SignalKind::PostureUpright,
            prov,
        );
        assert_eq!(
            s.trigger_signal_kind.to_u16(),
            SignalKind::PostureUpright.to_u16()
        );
        assert_eq!(s.trigger_provenance.producer_id, *b"pose-perceptor__");
        assert_eq!(s.trigger_provenance.evidence_code, 1);

        // bytes roundtrip: Pod struct survives bytemuck encode/decode
        let bytes = bytemuck::bytes_of(&s);
        let decoded: &ClinicalStateV1 = bytemuck::from_bytes(bytes);
        assert_eq!(decoded.state, ClinicalState::ExitAttempt);
        assert_eq!(decoded.prev_state, ClinicalState::Monitoring);
        assert_eq!(
            decoded.trigger_signal_kind.to_u16(),
            SignalKind::PostureUpright.to_u16()
        );
        assert_eq!(decoded.trigger_provenance.evidence_code, 1);
    }

    #[test]
    fn scene_mode_sentinel_has_zeroed_provenance() {
        // In scene-mode ticks, trigger_provenance is all-zeroes.
        // world1 detects this via producer_id == [0u8; 16] and
        // treats provenance as "no signal attribution available".
        let s = ClinicalStateV1::new(
            ClinicalState::Monitoring,
            ClinicalState::Idle,
            TRACK_ID_AGGREGATE,
            CaptureMonoNs(1000),
            WallNs(2000),
            2000,
            1000,
            SignalKind::Occupancy, // sentinel for "no signal"
            Provenance::default(), // all-zeroes = scene-mode
        );
        assert_eq!(s.trigger_provenance.producer_id, [0u8; 16]);
        assert_eq!(s.trigger_provenance.evidence_code, 0);
    }
}
