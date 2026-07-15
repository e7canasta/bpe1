//! ClinicalSignalV1: semantic-signal wire format
//! ================================================================================
//!
//! Tagged-union wire format for the clinical-signal bus: a single #[repr(C)] type
//! published on the "{prefix}/ClinicalSignal" iceoryx2 service. Perceptors (daemons)
//! produce signals; the clinical workflow consumes them, blind to origin.
//!
//! Pattern follows SceneEventV1 (event/wire.rs): #[repr(C)] union with uniform-size
//! variants, #[repr(u16)] discriminant, bytemuck Pod+Zeroable, size asserts.
//!
//! Two natures (ADR-005 legacy, carrier/stimulus contract):
//!   Carrier = 0 — state with continuous value, sample-and-hold (e.g. Occupancy=1)
//!   Stimulus = 1 — discrete event, consumed once from FIFO (e.g. FallDetected)

use core::fmt;

// ── Signal nature ───────────────────────────────────────────

/// Signal nature: carrier (sample-and-hold) or stimulus (FIFO-drained).
///
/// `#[repr(u8)]` for 1-byte wire encoding (same layout as raw `u8`).
/// `#[non_exhaustive]` — future natures added without breaking consumers.
///
/// Manual Pod+Zeroable impl (not derive): bytemuck 1.25 doesn't support
/// `#[derive(Pod)]` on `#[repr(u8)]` enums.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
#[non_exhaustive]
pub enum SignalNature {
    /// Carrier signal: state with continuous value (sample-and-hold).
    /// The workflow reads the last-published value per kind each scan.
    Carrier = 0,
    /// Stimulus signal: discrete event, consumed once (FIFO drained).
    Stimulus = 1,
}

// Manual Pod+Zeroable for #[repr(u8)] enum (bytemuck 1.25 doesn't derive on enums).
unsafe_impl_shm_send!(SignalNature, pod_zeroable);

// ── SignalKind discriminant ─────────────────────────────────

/// Semantic-signal kind. `#[repr(u16)]` for compact wire and append-only
/// catalogue (new signals added at the end; never renumbered).
///
/// Manual Pod+Zeroable impl (not derive): bytemuck 1.25 doesn't support
/// `#[derive(Pod)]` on `#[repr(u16)]` enums. When upstream adds support,
/// replace the two unsafe impls below with `#[derive(Pod, Zeroable)]`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u16)]
#[non_exhaustive]
pub enum SignalKind {
    /// Person count in the monitored room (carrier). Payload: OccupancyData.
    Occupancy = 0,
    /// Resident is lying down (carrier). Payload: PostureData (state=Lying).
    PostureLying = 1,
    /// Resident is upright (carrier). Payload: PostureData (state=Upright).
    PostureUpright = 2,
    /// Resident proximity to bed edge (carrier). Payload: EdgeProximityData.
    EdgeProximity = 3,
    /// Bed exit confirmed (stimulus). Payload: BedExitData.
    BedExit = 4,
    /// Fall detected (stimulus). Payload: FallData.
    Fall = 5,
}

// Manual Pod+Zeroable for #[repr(u16)] enum (bytemuck 1.25 doesn't derive on enums).
unsafe_impl_shm_send!(SignalKind, pod_zeroable);

impl SignalNature {
    /// Safe constructor from wire value. Returns `None` for unknown discriminants
    /// (values outside 0..=1). Consumers use this instead of raw `transmute` or
    /// `as` cast — `#[non_exhaustive]` means future values must not silently
    /// become valid variants.
    #[must_use]
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Carrier),
            1 => Some(Self::Stimulus),
            _ => None,
        }
    }

    /// Wire value for this discriminant (append-only — never renumbered).
    #[must_use]
    pub const fn to_u8(self) -> u8 {
        self as u8
    }
}

impl SignalKind {
    /// Safe constructor from wire value. Returns `None` for unknown discriminants
    /// (values outside 0..=5). Consumers use this instead of raw transmute.
    #[must_use]
    pub const fn from_u16(v: u16) -> Option<Self> {
        match v {
            0 => Some(Self::Occupancy),
            1 => Some(Self::PostureLying),
            2 => Some(Self::PostureUpright),
            3 => Some(Self::EdgeProximity),
            4 => Some(Self::BedExit),
            5 => Some(Self::Fall),
            _ => None,
        }
    }

    /// Wire value for this discriminant (append-only — never renumbered).
    #[must_use]
    pub const fn to_u16(self) -> u16 {
        self as u16
    }
}

// ── Posture state constants (for PostureData::state) ─────────

/// Posture state wire value: resident is lying down.
pub const POSTURE_LYING: u8 = 0;
/// Posture state wire value: resident is upright (standing or sitting).
pub const POSTURE_UPRIGHT: u8 = 1;
/// Posture state wire value: resident is sitting.
pub const POSTURE_SITTING: u8 = 2;

// ── Evidence code constants (for Provenance::evidence_code) ──

/// No evidence specified / default.
pub const EVIDENCE_UNSPECIFIED: u32 = 0;
/// Posture derived from COCO-17 keypoint head position.
pub const EVIDENCE_KEYPOINT_HEAD: u32 = 1;
/// Posture derived from bounding-box aspect ratio.
pub const EVIDENCE_BBOX_ASPECT: u32 = 2;
/// Occupancy derived from world0 ZoneOccupied/Vacated events.
pub const EVIDENCE_WORLD0_OCCUPANCY: u32 = 3;
/// Edge proximity derived from bbox-to-zone distance.
pub const EVIDENCE_BBOX_TO_EDGE: u32 = 4;
/// Edge proximity derived from head point primitive (BodyPartV1 / PartId::Head).
pub const EVIDENCE_HEAD_TO_EDGE: u32 = 5;

// ── track_id sentinel ───────────────────────────────────────

/// Sentinel `track_id` for aggregate/room-level signals that are not
/// per-subject (e.g. `Occupancy` — "how many people in the room", not
/// "what is subject X doing"). Per-subject signals carry the world0
/// track_id of the relevant entity.
pub const TRACK_ID_AGGREGATE: u64 = 0;

// ── Timestamp newtypes (swap-proof, zero-cost) ──────────────

/// Capture timestamp: `CLOCK_MONOTONIC` nanoseconds since boot (BC-009).
///
/// Newtype wrapper — prevents silent swap with [`WallNs`] in constructors.
/// Use for staleness/age and event ordering across processes on the same box.
/// Never steps backward under NTP.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(transparent)]
pub struct CaptureMonoNs(pub i64);

/// Wall-clock timestamp: `CLOCK_REALTIME` nanoseconds since Unix epoch.
///
/// Newtype wrapper — prevents silent swap with [`CaptureMonoNs`] in constructors.
/// Forensics and recording only; may jump under NTP. Never use for ordering.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(transparent)]
pub struct WallNs(pub i64);

// ── Provenance ──────────────────────────────────────────────

/// Signal provenance: who produced this signal, with what model and evidence.
///
/// The workflow ignores provenance for decision-making (origin-blind);
/// world1 and the mana-recorder capture it for auditability
/// (chain-of-custody, ADR-R2-008).
#[derive(Copy, Clone, Debug, Default, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct Provenance {
    /// Producer identity (e.g. "occupancy-detector", "pose-detector").
    pub producer_id: [u8; 16],
    /// Model fingerprint — first 128 bits of the SHA-256 model hash (BC-012).
    ///
    /// BC-012 defines the full 32-byte fingerprint on detection/pose/segmentation
    /// batches. Provenance truncates to 16 bytes for wire compactness: collision
    /// risk < 2⁻¹²⁸ for clinical model populations (< 100 models per deployment).
    pub model_fingerprint: [u8; 16],
    /// Evidence that triggered this signal (e.g. keypoint-head, bbox-aspect).
    pub evidence_code: u32,
    #[doc(hidden)]
    pub _pad: u32,
}

// ── Payload data types (one per SignalKind variant) ──────────
// All 32 bytes — every variant exactly fills the SignalPayload union so
// no uninitialized tail bytes cross shared memory (replay determinism).

/// Occupancy signal payload: how many persons are in the monitored room.
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct OccupancyData {
    pub count: u32,
    #[doc(hidden)]
    pub _pad: [u8; 28],
}

/// Posture signal payload: the resident's body position.
///
/// `state` is one of [`POSTURE_LYING`], [`POSTURE_UPRIGHT`], [`POSTURE_SITTING`].
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct PostureData {
    pub state: u8,
    #[doc(hidden)]
    pub _pad: [u8; 31],
}

/// Edge proximity signal payload: distance from resident bbox to bed edge.
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct EdgeProximityData {
    /// Signed distance in millimetres — negative = past the edge (over the side).
    pub distance_mm: f32,
    #[doc(hidden)]
    pub _pad: [u8; 28],
}

/// Bed exit signal payload: stimulus — no extra data beyond confidence in header.
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct BedExitData {
    #[doc(hidden)]
    pub _pad: [u8; 32],
}

/// Fall detected signal payload: stimulus — no extra data beyond confidence in header.
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct FallData {
    #[doc(hidden)]
    pub _pad: [u8; 32],
}

// ── SignalPayload tagged union ──────────────────────────────

/// Union of all signal payloads. Every variant is exactly 32 bytes.
///
/// All variant types derive Pod+Zeroable and are the same size, so the active
/// variant always fully initializes the union — no uninitialized tail bytes
/// cross shared memory.
///
/// Manual Pod+Zeroable impl (not derive): bytemuck 1.25 doesn't support
/// `#[derive(Pod)]` on `#[repr(C)]` unions. When upstream adds union Pod
/// derive support, replace the two unsafe impls below with `#[derive(Pod, Zeroable)]`.
#[derive(Copy, Clone)]
#[repr(C)]
pub union SignalPayload {
    pub occupancy: OccupancyData,
    pub posture: PostureData,
    pub edge_proximity: EdgeProximityData,
    pub bed_exit: BedExitData,
    pub fall: FallData,
}
const _SP_SZ: [(); 32] = [(); core::mem::size_of::<SignalPayload>()];

// SignalPayload is a #[repr(C)] union — manual Pod+Zeroable needed.
unsafe_impl_shm_send!(SignalPayload, pod_zeroable);

// ── ClinicalSignalV1 — the semantic-signal wire type ────────

/// Wire format published on iceoryx2 "{prefix}/ClinicalSignal" service.
///
/// ## Layout
///   offset   0: schema_version: u32     (4 bytes)
///   offset   4: kind: SignalKind         (2 bytes, #[repr(u16)])
///   offset   6: nature: u8              (1 byte)
///   offset   7: _pad: u8                (1 byte)
///   offset   8: confidence: f32         (4 bytes)
///   offset  12: _pad_align: [u8; 4]     (explicit, align u64 to offset 16)
///   offset  16: track_id: u64           (8 bytes)
///   offset  24: capture_mono_ns: i64    (8 bytes)
///   offset  32: wall_ns: i64            (8 bytes)
///   offset  40: provenance: Provenance  (40 bytes)
///   offset  80: payload: SignalPayload  (32 bytes)
///
/// Total: 112 bytes.
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct ClinicalSignalV1 {
    /// Wire schema version (currently 1). Bump on any append-only ABI change.
    pub schema_version: u32,
    /// Signal kind — which union variant is active.
    pub kind: SignalKind,
    /// Carrier (sample-and-hold) or stimulus (FIFO-drained).
    pub nature: SignalNature,
    #[doc(hidden)]
    pub _pad: u8,
    /// Detection / classification confidence [0.0, 1.0].
    pub confidence: f32,
    /// Explicit padding — aligns u64 fields to offset 16 (bytemuck rejects
    /// implicit C-layout padding).
    #[doc(hidden)]
    pub _pad_align: [u8; 4],
    /// Subject identity (correlates with world0 track_id).
    pub track_id: u64,
    /// Capture timestamp — CLOCK_MONOTONIC since boot (BC-009). Use for
    /// staleness/age and event ordering across processes on the same box.
    /// Never steps backward under NTP.
    pub capture_mono_ns: CaptureMonoNs,
    /// Wall-clock timestamp (CLOCK_REALTIME, ns since Unix epoch). Forensics
    /// and recording only; may jump under NTP. Never use for ordering.
    pub wall_ns: WallNs,
    /// Signal provenance — who produced it, with what model and evidence.
    pub provenance: Provenance,
    /// Signal payload — the active variant is determined by `kind`.
    pub payload: SignalPayload,
}
const _CS_SZ: [(); 112] = [(); core::mem::size_of::<ClinicalSignalV1>()];

// Every payload variant must EXACTLY fill the 32-byte union.
// Discriminant enums must match their repr size (1 byte for SignalNature, 2 for SignalKind).
const _: () = {
    assert!(
        core::mem::size_of::<SignalPayload>() == 32,
        "SignalPayload size"
    );
    assert!(
        core::mem::size_of::<OccupancyData>() == 32,
        "OccupancyData under-fills union"
    );
    assert!(
        core::mem::size_of::<PostureData>() == 32,
        "PostureData under-fills union"
    );
    assert!(
        core::mem::size_of::<EdgeProximityData>() == 32,
        "EdgeProximityData under-fills union"
    );
    assert!(
        core::mem::size_of::<BedExitData>() == 32,
        "BedExitData under-fills union"
    );
    assert!(
        core::mem::size_of::<FallData>() == 32,
        "FallData under-fills union"
    );
    assert!(core::mem::size_of::<Provenance>() == 40, "Provenance size");
    assert!(
        core::mem::size_of::<SignalNature>() == 1,
        "SignalNature must be 1 byte (repr(u8))"
    );
};

impl ClinicalSignalV1 {
    pub const CURRENT_SCHEMA_VERSION: u32 = 1;

    /// Reconstruct from bytes. Returns `None` on short slices or misalignment.
    pub fn try_from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 112 {
            return None;
        }
        bytemuck::try_from_bytes::<ClinicalSignalV1>(&bytes[..112])
            .ok()
            .copied()
    }

    // ── Constructors ─────────────────────────────────────────

    /// Build an Occupancy carrier signal.
    pub fn occupancy(
        count: u32,
        confidence: f32,
        track_id: u64,
        capture_mono_ns: CaptureMonoNs,
        wall_ns: WallNs,
        producer_id: [u8; 16],
        model_fingerprint: [u8; 16],
    ) -> Self {
        Self {
            schema_version: Self::CURRENT_SCHEMA_VERSION,
            kind: SignalKind::Occupancy,
            nature: SignalNature::Carrier,
            _pad: 0,
            _pad_align: [0u8; 4],
            confidence,
            track_id,
            capture_mono_ns,
            wall_ns,
            provenance: Provenance {
                producer_id,
                model_fingerprint,
                evidence_code: EVIDENCE_WORLD0_OCCUPANCY,
                _pad: 0,
            },
            payload: SignalPayload {
                occupancy: OccupancyData {
                    count,
                    _pad: [0u8; 28],
                },
            },
        }
    }

    /// Build a PostureLying carrier signal.
    pub fn posture_lying(
        confidence: f32,
        track_id: u64,
        capture_mono_ns: CaptureMonoNs,
        wall_ns: WallNs,
        producer_id: [u8; 16],
        model_fingerprint: [u8; 16],
        evidence_code: u32,
    ) -> Self {
        Self {
            schema_version: Self::CURRENT_SCHEMA_VERSION,
            kind: SignalKind::PostureLying,
            nature: SignalNature::Carrier,
            _pad: 0,
            _pad_align: [0u8; 4],
            confidence,
            track_id,
            capture_mono_ns,
            wall_ns,
            provenance: Provenance {
                producer_id,
                model_fingerprint,
                evidence_code,
                _pad: 0,
            },
            payload: SignalPayload {
                posture: PostureData {
                    state: POSTURE_LYING,
                    _pad: [0u8; 31],
                },
            },
        }
    }

    /// Build a PostureUpright carrier signal.
    pub fn posture_upright(
        confidence: f32,
        track_id: u64,
        capture_mono_ns: CaptureMonoNs,
        wall_ns: WallNs,
        producer_id: [u8; 16],
        model_fingerprint: [u8; 16],
        evidence_code: u32,
    ) -> Self {
        Self {
            schema_version: Self::CURRENT_SCHEMA_VERSION,
            kind: SignalKind::PostureUpright,
            nature: SignalNature::Carrier,
            _pad: 0,
            _pad_align: [0u8; 4],
            confidence,
            track_id,
            capture_mono_ns,
            wall_ns,
            provenance: Provenance {
                producer_id,
                model_fingerprint,
                evidence_code,
                _pad: 0,
            },
            payload: SignalPayload {
                posture: PostureData {
                    state: POSTURE_UPRIGHT,
                    _pad: [0u8; 31],
                },
            },
        }
    }

    // ── Accessors ────────────────────────────────────────────

    /// Read the occupancy payload if `kind == Occupancy`.
    pub fn occupancy_data(&self) -> Option<&OccupancyData> {
        if self.kind == SignalKind::Occupancy {
            // SAFETY: kind guards the active variant; union is #[repr(C)] Pod.
            #[allow(unsafe_code)]
            unsafe {
                Some(&self.payload.occupancy)
            }
        } else {
            None
        }
    }

    /// Read the posture payload if kind is PostureLying or PostureUpright.
    pub fn posture_data(&self) -> Option<&PostureData> {
        if self.kind == SignalKind::PostureLying || self.kind == SignalKind::PostureUpright {
            // SAFETY: kind guards the active variant; union is #[repr(C)] Pod.
            #[allow(unsafe_code)]
            unsafe {
                Some(&self.payload.posture)
            }
        } else {
            None
        }
    }

    /// Read the edge proximity payload if `kind == EdgeProximity`.
    pub fn edge_proximity_data(&self) -> Option<&EdgeProximityData> {
        if self.kind == SignalKind::EdgeProximity {
            #[allow(unsafe_code)]
            unsafe {
                Some(&self.payload.edge_proximity)
            }
        } else {
            None
        }
    }

    /// Returns true if this signal is a carrier (sample-and-hold).
    pub fn is_carrier(&self) -> bool {
        matches!(self.nature, SignalNature::Carrier)
    }

    /// Returns true if this signal is a stimulus (FIFO-drained).
    pub fn is_stimulus(&self) -> bool {
        matches!(self.nature, SignalNature::Stimulus)
    }
}

impl crate::SchemaVersioned for ClinicalSignalV1 {
    const CURRENT_SCHEMA_VERSION: u32 = Self::CURRENT_SCHEMA_VERSION;
    fn schema_version(&self) -> u32 {
        self.schema_version
    }
}

impl Default for ClinicalSignalV1 {
    fn default() -> Self {
        Self {
            schema_version: Self::CURRENT_SCHEMA_VERSION,
            kind: SignalKind::Occupancy,
            nature: SignalNature::Carrier,
            _pad: 0,
            _pad_align: [0u8; 4],
            confidence: 0.0,
            track_id: 0,
            capture_mono_ns: CaptureMonoNs(0),
            wall_ns: WallNs(0),
            provenance: Provenance {
                producer_id: [0u8; 16],
                model_fingerprint: [0u8; 16],
                evidence_code: 0,
                _pad: 0,
            },
            payload: SignalPayload {
                occupancy: OccupancyData {
                    count: 0,
                    _pad: [0u8; 28],
                },
            },
        }
    }
}

impl fmt::Debug for SignalPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignalPayload").finish()
    }
}

impl fmt::Debug for ClinicalSignalV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClinicalSignalV1")
            .field("schema_version", &self.schema_version)
            .field("kind", &self.kind)
            .field("nature", &self.nature)
            .field("confidence", &self.confidence)
            .field("track_id", &self.track_id)
            .field("capture_mono_ns", &self.capture_mono_ns)
            .field("wall_ns", &self.wall_ns)
            .finish()
    }
}

// Send+Sync for union-containing types handled by unsafe_impl_shm_send! macro (ADR-001).
unsafe_impl_shm_send!(ClinicalSignalV1, send_sync);
unsafe_impl_shm_send!(SignalPayload, send_sync);

// Iceoryx2 ZeroCopySend handled by unsafe_impl_shm_send! macro calls above.

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    // ── Size asserts (compile-time already checked; runtime sanity) ──

    #[test]
    fn clinical_signal_size() {
        assert_eq!(core::mem::size_of::<ClinicalSignalV1>(), 112);
    }

    #[test]
    fn signal_payload_size() {
        assert_eq!(core::mem::size_of::<SignalPayload>(), 32);
    }

    #[test]
    fn provenance_size() {
        assert_eq!(core::mem::size_of::<Provenance>(), 40);
    }

    // ── Round-trip via bytemuck ─────────────────────────────

    #[test]
    fn occupancy_round_trip() {
        let producer = *b"occupancy-detect";
        let fingerprint = [0xDEu8; 16];
        let s = ClinicalSignalV1::occupancy(
            1,
            0.95,
            42,
            CaptureMonoNs(1_000_000_000),
            WallNs(1_700_000_000_000_000_000),
            producer,
            fingerprint,
        );
        let bytes = bytemuck::bytes_of(&s);
        assert_eq!(bytes.len(), 112);
        let s2 = ClinicalSignalV1::try_from_bytes(bytes).expect("round-trip");
        assert_eq!(s2.kind, SignalKind::Occupancy);
        assert_eq!(s2.is_carrier(), true);
        let occ = s2.occupancy_data().expect("kind guards payload");
        assert_eq!(occ.count, 1);
        assert_eq!(s2.confidence, 0.95);
        assert_eq!(s2.track_id, 42);
        assert_eq!(s2.capture_mono_ns, CaptureMonoNs(1_000_000_000));
        assert_eq!(s2.wall_ns, WallNs(1_700_000_000_000_000_000));
        assert_eq!(&s2.provenance.producer_id, &producer);
        assert_eq!(&s2.provenance.model_fingerprint, &fingerprint);
    }

    #[test]
    fn posture_lying_round_trip() {
        let producer = *b"pose-detector___";
        let s = ClinicalSignalV1::posture_lying(
            0.89,
            7,
            CaptureMonoNs(2_000_000_000),
            WallNs(1_700_000_000_000_000_001),
            producer,
            [0xABu8; 16],
            EVIDENCE_KEYPOINT_HEAD,
        );
        let s2 = ClinicalSignalV1::try_from_bytes(bytemuck::bytes_of(&s)).expect("round-trip");
        assert_eq!(s2.kind, SignalKind::PostureLying);
        assert_eq!(s2.is_carrier(), true);
        let posture = s2.posture_data().expect("kind guards payload");
        assert_eq!(posture.state, POSTURE_LYING);
        assert_eq!(s2.provenance.evidence_code, 1);
    }

    #[test]
    fn posture_upright_round_trip() {
        let s = ClinicalSignalV1::posture_upright(
            0.91,
            7,
            CaptureMonoNs(3_000_000_000),
            WallNs(1_700_000_000_000_000_002),
            *b"pose-detector___",
            [0xABu8; 16],
            EVIDENCE_BBOX_ASPECT,
        );
        let s2 = ClinicalSignalV1::try_from_bytes(bytemuck::bytes_of(&s)).expect("round-trip");
        assert_eq!(s2.kind, SignalKind::PostureUpright);
        let posture = s2.posture_data().expect("kind guards payload");
        assert_eq!(posture.state, POSTURE_UPRIGHT);
        assert_eq!(s2.provenance.evidence_code, 2);
    }

    #[test]
    fn accessor_rejects_wrong_kind() {
        let s = ClinicalSignalV1::occupancy(
            2,
            0.8,
            1,
            CaptureMonoNs(0),
            WallNs(0),
            [0u8; 16],
            [0u8; 16],
        );
        assert!(s.posture_data().is_none());
        assert!(s.edge_proximity_data().is_none());
        assert!(s.occupancy_data().is_some());
    }

    #[test]
    fn posture_accessor_works_for_both_posture_kinds() {
        let lying = ClinicalSignalV1::posture_lying(
            0.9,
            1,
            CaptureMonoNs(0),
            WallNs(0),
            [0u8; 16],
            [0u8; 16],
            0,
        );
        let upright = ClinicalSignalV1::posture_upright(
            0.85,
            1,
            CaptureMonoNs(0),
            WallNs(0),
            [0u8; 16],
            [0u8; 16],
            0,
        );
        assert!(lying.posture_data().is_some());
        assert!(upright.posture_data().is_some());
        assert_eq!(lying.posture_data().unwrap().state, POSTURE_LYING);
        assert_eq!(upright.posture_data().unwrap().state, POSTURE_UPRIGHT);
    }

    #[test]
    fn default_is_valid_zeroable() {
        let s = ClinicalSignalV1::default();
        assert_eq!(s.kind, SignalKind::Occupancy);
        assert_eq!(s.is_carrier(), true);
        let occ = s.occupancy_data().expect("default kind is Occupancy");
        assert_eq!(occ.count, 0);
        // Zeroed bytes should round-trip
        let s2 = ClinicalSignalV1::try_from_bytes(bytemuck::bytes_of(&s)).expect("zero round-trip");
        assert_eq!(s2.occupancy_data().unwrap().count, 0);
    }

    #[test]
    fn kind_discriminant_values() {
        assert_eq!(SignalKind::Occupancy as u16, 0);
        assert_eq!(SignalKind::PostureLying as u16, 1);
        assert_eq!(SignalKind::PostureUpright as u16, 2);
        assert_eq!(SignalKind::EdgeProximity as u16, 3);
        assert_eq!(SignalKind::BedExit as u16, 4);
        assert_eq!(SignalKind::Fall as u16, 5);
    }

    #[test]
    fn stimulus_nature() {
        // BedExit and Fall are stimuli — construct them manually to verify nature
        let s = ClinicalSignalV1 {
            schema_version: ClinicalSignalV1::CURRENT_SCHEMA_VERSION,
            kind: SignalKind::BedExit,
            nature: SignalNature::Stimulus,
            _pad: 0,
            _pad_align: [0u8; 4],
            confidence: 0.99,
            track_id: 3,
            capture_mono_ns: CaptureMonoNs(100),
            wall_ns: WallNs(200),
            provenance: Provenance {
                producer_id: *b"exit-detector___",
                model_fingerprint: [0u8; 16],
                evidence_code: 0,
                _pad: 0,
            },
            payload: SignalPayload {
                bed_exit: BedExitData { _pad: [0u8; 32] },
            },
        };
        assert_eq!(s.kind, SignalKind::BedExit);
        assert!(s.is_stimulus());
        assert!(!s.is_carrier());
    }

    #[test]
    fn provenance_round_trip() {
        let p = Provenance {
            producer_id: *b"edge-detector___",
            model_fingerprint: [0xBAu8; 16],
            evidence_code: 42,
            _pad: 0,
        };
        let bytes = bytemuck::bytes_of(&p);
        assert_eq!(bytes.len(), 40);
        let p2: &Provenance = bytemuck::from_bytes(bytes);
        assert_eq!(&p2.producer_id, b"edge-detector___");
        assert_eq!(p2.evidence_code, 42);
    }

    #[test]
    fn try_from_bytes_short_slice() {
        let short = [0u8; 100];
        assert!(ClinicalSignalV1::try_from_bytes(&short).is_none());
    }

    #[test]
    fn signal_nature_from_u8_known_and_unknown() {
        assert_eq!(SignalNature::from_u8(0), Some(SignalNature::Carrier));
        assert_eq!(SignalNature::from_u8(1), Some(SignalNature::Stimulus));
        assert_eq!(SignalNature::from_u8(2), None);
        assert_eq!(SignalNature::from_u8(99), None);
        assert_eq!(SignalNature::from_u8(u8::MAX), None);
    }

    #[test]
    fn signal_nature_to_u8_round_trip() {
        assert_eq!(SignalNature::Carrier.to_u8(), 0);
        assert_eq!(SignalNature::Stimulus.to_u8(), 1);
        assert_eq!(SignalNature::from_u8(0).unwrap().to_u8(), 0);
        assert_eq!(SignalNature::from_u8(1).unwrap().to_u8(), 1);
    }

    #[test]
    fn signal_kind_from_u16_known_and_unknown() {
        assert_eq!(SignalKind::from_u16(0), Some(SignalKind::Occupancy));
        assert_eq!(SignalKind::from_u16(1), Some(SignalKind::PostureLying));
        assert_eq!(SignalKind::from_u16(2), Some(SignalKind::PostureUpright));
        assert_eq!(SignalKind::from_u16(3), Some(SignalKind::EdgeProximity));
        assert_eq!(SignalKind::from_u16(4), Some(SignalKind::BedExit));
        assert_eq!(SignalKind::from_u16(5), Some(SignalKind::Fall));
        assert_eq!(SignalKind::from_u16(6), None);
        assert_eq!(SignalKind::from_u16(99), None);
        assert_eq!(SignalKind::from_u16(u16::MAX), None);
    }

    #[test]
    fn signal_kind_to_u16_round_trip() {
        for v in 0u16..=5u16 {
            let kind = SignalKind::from_u16(v).unwrap();
            assert_eq!(kind.to_u16(), v);
        }
    }

    // ── Send/Sync invariants (Linux kernel — doc-comment in event/wire.rs) ──

    #[test]
    fn clinical_signal_types_are_send() {
        fn assert_send<T: Send>() {}
        assert_send::<ClinicalSignalV1>();
        assert_send::<SignalPayload>();
        assert_send::<Provenance>();
        assert_send::<SignalKind>();
        assert_send::<SignalNature>();
    }

    #[test]
    fn clinical_signal_types_are_sync() {
        fn assert_sync<T: Sync>() {}
        assert_sync::<ClinicalSignalV1>();
        assert_sync::<SignalPayload>();
        assert_sync::<Provenance>();
    }

    #[test]
    fn signal_nature_size_is_1_byte() {
        assert_eq!(core::mem::size_of::<SignalNature>(), 1);
    }
}
