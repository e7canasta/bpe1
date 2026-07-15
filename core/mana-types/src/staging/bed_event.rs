//! BedEventV1: bed-monitoring event wire format
//! ===========================================================================
//!
//! Published on "{prefix}/BedEvent" by mana-bed-monitor (a /Scene sink). Carries
//! room-level bed-monitoring transitions so downstream tools (mana-bag, alerting)
//! can record/react without re-deriving the FSM:
//!
//!   • StateChange — the room occupancy/bed state changed (from → to).
//!   • GetUpAlert  — the lone resident left the bed (POI→Active): trying to get up.
//!
//! Plain-Pod struct (like ClinicalStateV1): discriminants are stored as u32 so
//! the whole struct is `#[derive(Pod)]`-able with no manual union/enum unsafe.

/// Room occupancy / bed state. Wire discriminant is the `u32` value.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum BedRoomState {
    Empty = 0,
    Occupied = 1,
    ResidentInBed = 2,
    Assisted = 3,
    /// Startup / post-restart: no observation yet. Distinguishes "the monitor
    /// just came online" from "the room was actually empty".
    Unknown = 4,
}

impl BedRoomState {
    #[must_use]
    pub const fn from_u32(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::Empty),
            1 => Some(Self::Occupied),
            2 => Some(Self::ResidentInBed),
            3 => Some(Self::Assisted),
            4 => Some(Self::Unknown),
            _ => None,
        }
    }

    #[must_use]
    pub const fn to_u32(self) -> u32 {
        self as u32
    }

    /// Spanish operator-facing label.
    pub const fn label_es(self) -> &'static str {
        match self {
            Self::Empty => "habitación vacía",
            Self::Occupied => "habitación ocupada",
            Self::ResidentInBed => "residente en cama",
            Self::Assisted => "habitación asistida",
            Self::Unknown => "sin determinar",
        }
    }

    /// Stable machine key (for UIs / JSON — never localized).
    pub const fn key(self) -> &'static str {
        match self {
            Self::Empty => "empty",
            Self::Occupied => "occupied",
            Self::ResidentInBed => "resident_in_bed",
            Self::Assisted => "assisted",
            Self::Unknown => "unknown",
        }
    }
}

/// What kind of bed event this is. Wire discriminant is the `u32` value.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum BedEventKind {
    /// Room state transitioned (`from_state` → `to_state`).
    StateChange = 0,
    /// Lone resident left the bed (POI→Active) — trying to get up.
    GetUpAlert = 1,
    // ── In-bed posture substate (only while ResidentInBed, opt-in) ──
    /// A hand/foot entered the bed's edge band (5% border) — early warning.
    LimbNearEdge = 2,
    /// A hand/foot left the bed rectangle — alert (limb over the side).
    LimbOutOfBed = 3,
    /// The head reached the edge band or left the bed — strong alert (fall risk).
    HeadOffBed = 4,
    /// The resident resettled: all monitored keypoints back well inside the bed.
    InBedSettled = 5,
    /// Periodic snapshot of the current room state + substate (NOT a transition).
    /// Lets a subscriber joining mid-stream (e.g. a recorder) sync to the current
    /// state within one heartbeat instead of waiting for the next real change.
    Heartbeat = 6,
}

impl BedEventKind {
    #[must_use]
    pub const fn from_u32(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::StateChange),
            1 => Some(Self::GetUpAlert),
            2 => Some(Self::LimbNearEdge),
            3 => Some(Self::LimbOutOfBed),
            4 => Some(Self::HeadOffBed),
            5 => Some(Self::InBedSettled),
            6 => Some(Self::Heartbeat),
            _ => None,
        }
    }

    #[must_use]
    pub const fn to_u32(self) -> u32 {
        self as u32
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::StateChange => "state_change",
            Self::GetUpAlert => "get_up_alert",
            Self::LimbNearEdge => "limb_near_edge",
            Self::LimbOutOfBed => "limb_out_of_bed",
            Self::HeadOffBed => "head_off_bed",
            Self::InBedSettled => "in_bed_settled",
            Self::Heartbeat => "heartbeat",
        }
    }
}

/// In-bed posture substate (nested HSM under `ResidentInBed`). Wire discriminant
/// is the `u32` value carried in `BedEventV1.substate`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum BedSubstate {
    /// All monitored, visible keypoints inside the inner (safe) bed rect.
    Settled = 0,
    /// A hand/foot in the edge band.
    LimbNearEdge = 1,
    /// A hand/foot outside the bed.
    LimbOutOfBed = 2,
    /// Head in the edge band or outside — highest severity.
    HeadOffBed = 3,
    /// Not being evaluated (not in-bed, disabled, or no fresh pose).
    NotMonitored = 4,
}

impl BedSubstate {
    #[must_use]
    pub const fn from_u32(v: u32) -> Option<Self> {
        match v {
            0 => Some(Self::Settled),
            1 => Some(Self::LimbNearEdge),
            2 => Some(Self::LimbOutOfBed),
            3 => Some(Self::HeadOffBed),
            4 => Some(Self::NotMonitored),
            _ => None,
        }
    }
    #[must_use]
    pub const fn to_u32(self) -> u32 {
        self as u32
    }
    pub const fn label_es(self) -> &'static str {
        match self {
            Self::Settled => "acomodado en cama",
            Self::LimbNearEdge => "extremidad en el borde",
            Self::LimbOutOfBed => "extremidad fuera de la cama",
            Self::HeadOffBed => "cabeza fuera de la cama",
            Self::NotMonitored => "sin evaluar",
        }
    }

    /// Stable machine key (for UIs / JSON — never localized).
    pub const fn key(self) -> &'static str {
        match self {
            Self::Settled => "settled",
            Self::LimbNearEdge => "limb_near_edge",
            Self::LimbOutOfBed => "limb_out_of_bed",
            Self::HeadOffBed => "head_off_bed",
            Self::NotMonitored => "not_monitored",
        }
    }
}

/// Body-part bitmask carried in `BedEventV1.parts` (which parts triggered the
/// substate). Groups of COCO-17 keypoints.
pub const PART_HEAD: u32 = 1; // nose + eyes + ears (0-4)
pub const PART_HANDS: u32 = 2; // wrists (9, 10)
pub const PART_FEET: u32 = 4; // ankles (15, 16)

/// Human-readable Spanish list of the parts in a bitmask, e.g. "cabeza+pies".
pub fn parts_label_es(parts: u32) -> &'static str {
    match parts & (PART_HEAD | PART_HANDS | PART_FEET) {
        0 => "-",
        PART_HEAD => "cabeza",
        PART_HANDS => "manos",
        PART_FEET => "pies",
        x if x == PART_HEAD | PART_HANDS => "cabeza+manos",
        x if x == PART_HEAD | PART_FEET => "cabeza+pies",
        x if x == PART_HANDS | PART_FEET => "manos+pies",
        _ => "cabeza+manos+pies",
    }
}

/// Bed-monitoring event published on `{prefix}/BedEvent`.
///
/// ## Layout (48 bytes, align 8 — no padding gaps)
///   offset  0: frame_id: u64        (8)
///   offset  8: timestamp_ns: i64    (8)
///   offset 16: schema_version: u32  (4)
///   offset 20: source_id: u32       (4)
///   offset 24: kind: u32            (4)  — BedEventKind discriminant
///   offset 28: from_state: u32      (4)  — BedRoomState discriminant
///   offset 32: to_state: u32        (4)  — BedRoomState discriminant
///   offset 36: n_present: u32       (4)  — persons in the room at the event
///   offset 40: substate: u32        (4)  — BedSubstate (v2; NotMonitored for room events)
///   offset 44: parts: u32           (4)  — body-part bitmask (v2; 0 for room events)
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct BedEventV1 {
    pub frame_id: u64,
    pub timestamp_ns: i64,
    pub schema_version: u32,
    /// FNV-1a hash of the producer stream id (compact; events are sparse).
    pub source_id: u32,
    pub kind: u32,
    pub from_state: u32,
    pub to_state: u32,
    pub n_present: u32,
    /// In-bed posture substate (v2). `NotMonitored` on room-level events.
    pub substate: u32,
    /// Body-part bitmask that triggered the substate (v2). 0 on room events.
    pub parts: u32,
}
const _BED_EVENT_SZ: [(); 48] = [(); core::mem::size_of::<BedEventV1>()];

unsafe_impl_shm_send!(BedEventV1);

impl BedEventV1 {
    pub const CURRENT_SCHEMA_VERSION: u32 = 2;

    /// Construct a state-change event (room level).
    pub fn state_change(
        frame_id: u64,
        timestamp_ns: i64,
        source_id: u32,
        from: BedRoomState,
        to: BedRoomState,
        n_present: u32,
    ) -> Self {
        Self {
            frame_id,
            timestamp_ns,
            schema_version: Self::CURRENT_SCHEMA_VERSION,
            source_id,
            kind: BedEventKind::StateChange.to_u32(),
            from_state: from.to_u32(),
            to_state: to.to_u32(),
            n_present,
            substate: BedSubstate::NotMonitored.to_u32(),
            parts: 0,
        }
    }

    /// Construct a get-up alert event (the resident is leaving the bed).
    pub fn get_up_alert(frame_id: u64, timestamp_ns: i64, source_id: u32, n_present: u32) -> Self {
        Self {
            frame_id,
            timestamp_ns,
            schema_version: Self::CURRENT_SCHEMA_VERSION,
            source_id,
            kind: BedEventKind::GetUpAlert.to_u32(),
            from_state: BedRoomState::ResidentInBed.to_u32(),
            to_state: BedRoomState::Occupied.to_u32(),
            n_present,
            substate: BedSubstate::NotMonitored.to_u32(),
            parts: 0,
        }
    }

    /// Construct an in-bed posture substate event (v2). `kind` describes the
    /// transition, `substate` the new substate, `parts` the offending body parts.
    pub fn in_bed_event(
        frame_id: u64,
        timestamp_ns: i64,
        source_id: u32,
        kind: BedEventKind,
        substate: BedSubstate,
        parts: u32,
    ) -> Self {
        Self {
            frame_id,
            timestamp_ns,
            schema_version: Self::CURRENT_SCHEMA_VERSION,
            source_id,
            kind: kind.to_u32(),
            // The room is still ResidentInBed for the whole substate lifetime.
            from_state: BedRoomState::ResidentInBed.to_u32(),
            to_state: BedRoomState::ResidentInBed.to_u32(),
            n_present: 1,
            substate: substate.to_u32(),
            parts,
        }
    }

    /// Construct a heartbeat: a periodic snapshot of the CURRENT room state and
    /// in-bed substate. `from_state == to_state == state` (no transition).
    pub fn heartbeat(
        frame_id: u64,
        timestamp_ns: i64,
        source_id: u32,
        state: BedRoomState,
        substate: BedSubstate,
        n_present: u32,
    ) -> Self {
        Self {
            frame_id,
            timestamp_ns,
            schema_version: Self::CURRENT_SCHEMA_VERSION,
            source_id,
            kind: BedEventKind::Heartbeat.to_u32(),
            from_state: state.to_u32(),
            to_state: state.to_u32(),
            n_present,
            substate: substate.to_u32(),
            parts: 0,
        }
    }

    /// Reconstruct from the first `size_of::<Self>()` bytes of a `[u8]` payload —
    /// the production-safe accessor (BC-006 pattern). Returns `None` on short
    /// slices or misalignment.
    pub fn try_from_bytes(bytes: &[u8]) -> Option<Self> {
        let sz = core::mem::size_of::<Self>();
        if bytes.len() < sz {
            return None;
        }
        bytemuck::try_from_bytes::<Self>(&bytes[..sz]).ok().copied()
    }

    pub fn kind_enum(&self) -> Option<BedEventKind> {
        BedEventKind::from_u32(self.kind)
    }
    pub fn from_state_enum(&self) -> Option<BedRoomState> {
        BedRoomState::from_u32(self.from_state)
    }
    pub fn to_state_enum(&self) -> Option<BedRoomState> {
        BedRoomState::from_u32(self.to_state)
    }
    pub fn substate_enum(&self) -> Option<BedSubstate> {
        BedSubstate::from_u32(self.substate)
    }
}

impl Default for BedEventV1 {
    fn default() -> Self {
        Self {
            frame_id: 0,
            timestamp_ns: 0,
            schema_version: Self::CURRENT_SCHEMA_VERSION,
            source_id: 0,
            kind: BedEventKind::StateChange.to_u32(),
            from_state: BedRoomState::Empty.to_u32(),
            to_state: BedRoomState::Empty.to_u32(),
            n_present: 0,
            substate: BedSubstate::NotMonitored.to_u32(),
            parts: 0,
        }
    }
}

impl crate::SchemaVersioned for BedEventV1 {
    const CURRENT_SCHEMA_VERSION: u32 = Self::CURRENT_SCHEMA_VERSION;
    fn schema_version(&self) -> u32 {
        self.schema_version
    }
}

/// FNV-1a hash of a stream id string → compact numeric `source_id`. Matches the
/// convention used by mana-scene-clinical so the same stream resolves alike.
pub fn hash_source_id(id: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in id.as_bytes() {
        hash ^= *byte as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bed_event_size_is_48() {
        assert_eq!(core::mem::size_of::<BedEventV1>(), 48);
    }

    #[test]
    fn in_bed_event_round_trips_and_carries_parts() {
        let e = BedEventV1::in_bed_event(
            700,
            1,
            hash_source_id("cam"),
            BedEventKind::HeadOffBed,
            BedSubstate::HeadOffBed,
            PART_HEAD | PART_FEET,
        );
        let bytes = bytemuck::bytes_of(&e);
        let back = BedEventV1::try_from_bytes(bytes).expect("valid");
        assert_eq!(back.kind_enum(), Some(BedEventKind::HeadOffBed));
        assert_eq!(back.substate_enum(), Some(BedSubstate::HeadOffBed));
        assert_eq!(back.parts, PART_HEAD | PART_FEET);
        assert_eq!(parts_label_es(back.parts), "cabeza+pies");
    }

    #[test]
    fn room_state_round_trip() {
        for v in 0..=3u32 {
            let s = BedRoomState::from_u32(v).expect("known state");
            assert_eq!(s.to_u32(), v);
        }
        assert_eq!(BedRoomState::from_u32(99), None);
    }

    #[test]
    fn get_up_alert_round_trips_through_bytes() {
        let e = BedEventV1::get_up_alert(426, 123, hash_source_id("cam"), 1);
        let bytes = bytemuck::bytes_of(&e);
        let back = BedEventV1::try_from_bytes(bytes).expect("valid");
        assert_eq!(back.kind_enum(), Some(BedEventKind::GetUpAlert));
        assert_eq!(back.from_state_enum(), Some(BedRoomState::ResidentInBed));
        assert_eq!(back.to_state_enum(), Some(BedRoomState::Occupied));
        assert_eq!(back.frame_id, 426);
    }
}
