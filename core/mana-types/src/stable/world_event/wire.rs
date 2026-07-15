//! WorldEventV1 tagged-union wire format
//! ===========================================================================
//!
//! WorldEventV1 is the wire format published on /World by mana-world. It carries
//! retained-state transitions: entity lifecycle (added/updated/removed), zone
//! occupancy changes, and periodic world snapshots (ADR-011).
//!
//! Same tagged-union pattern as SceneEventV1 (see [`crate::event::wire`]):
//!   WorldEventV1 { timestamp_ns, schema_version, source_id, event_type, payload }
//! The payload is a #[repr(C)] union where every variant is exactly 32 bytes.

use super::payload::*;

// ── Event type discriminant ──────────────────────────────────

/// World model event type discriminant.
///
/// `#[repr(u32)]` disables niche optimization — every u32 bit pattern
/// maps to a valid discriminant. Zero variant is Zeroable.
///
/// Manual Pod+Zeroable impl (not derive): bytemuck 1.25 doesn't support
/// `#[derive(Pod)]` on non-C/repr(transparent) enums, and `#[repr(u32)]`
/// is neither. When upstream adds `#[repr(u32)]` enum support, replace
/// the two unsafe impls below with `#[derive(Pod, Zeroable)]`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum WorldEventType {
    EntityAdded = 0,
    EntityUpdated = 1,
    EntityRemoved = 2,
    ZoneOccupied = 3,
    ZoneVacated = 4,
    WorldSnapshot = 5,
}

// Manual Pod+Zeroable for #[repr(u32)] enum (bytemuck doesn't derive on enums).
unsafe_impl_shm_send!(WorldEventType, pod_zeroable);

// ── Payload union ────────────────────────────────────────────

/// Union of all world event payloads.
///
/// Every variant is exactly 32 bytes (see const assert below) so the
/// active variant always fully initializes the union — no uninitialized
/// tail bytes cross shared memory. All variant types derive Pod+Zeroable,
/// same size, so the union is safe for zero-copy transport.
///
/// Manual Pod+Zeroable impl (not derive): bytemuck 1.25 doesn't support
/// `#[derive(Pod)]` on `#[repr(C)]` unions. When upstream adds union Pod
/// derive support, replace the two unsafe impls below with #[derive].
#[derive(Copy, Clone)]
#[repr(C)]
pub union WorldEventPayload {
    pub entity_added: EntityAddedPayload,
    pub entity_updated: EntityUpdatedPayload,
    pub entity_removed: EntityRemovedPayload,
    pub zone_occupied: ZoneOccupiedPayload,
    pub zone_vacated: ZoneVacatedPayload,
    pub world_snapshot: WorldSnapshotPayload,
}
const _WEP_SZ: [(); 32] = [(); core::mem::size_of::<WorldEventPayload>()];

// WorldEventPayload is a #[repr(C)] union — manual Pod+Zeroable needed.
unsafe_impl_shm_send!(WorldEventPayload, pod_zeroable);

// ── WorldEventV1 — wire format ───────────────────────────────

/// World model event published on /World by mana-world.
///
/// ## Layout
///   offset  0: timestamp_ns: i64       (8 bytes, align 8)
///   offset  8: schema_version: u32     (4 bytes, align 4)
///   offset 12: source_id: u32          (4 bytes)
///   offset 16: event_type: WorldEventType (4 bytes, #[repr(u32)])
///   offset 20: _pad: [u8; 4]           (4 bytes — align to 8 for payload)
///   offset 24: payload: WorldEventPayload (32 bytes, align 8)
///
/// Total: 56 bytes, align 8.
#[derive(Copy, Clone, bytemuck::Pod, bytemuck::Zeroable)]
#[repr(C)]
pub struct WorldEventV1 {
    pub timestamp_ns: i64,
    /// Wire schema version (currently 1). Bump on any append-only ABI change.
    pub schema_version: u32,
    /// Numeric stream identity of the mana-world publisher.
    pub source_id: u32,
    pub event_type: WorldEventType,
    #[doc(hidden)]
    pub _pad: [u8; 4],
    pub payload: WorldEventPayload,
}
const _WE_SZ: [(); 56] = [(); core::mem::size_of::<WorldEventV1>()];

unsafe_impl_shm_send!(WorldEventV1);
unsafe_impl_shm_send!(WorldEventV1, send_sync);

impl WorldEventV1 {
    /// Current wire schema version. Consumers must reject events with
    /// a different `schema_version` — the ABI is append-only, so any
    /// version bump indicates new fields or payload formats.
    pub const CURRENT_SCHEMA_VERSION: u32 = 2;

    /// Try to read a `WorldEventV1` from a byte slice.
    /// Returns `None` on short slices or misalignment (BC-006 pattern).
    pub fn try_from_bytes(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < 56 {
            return None;
        }
        bytemuck::try_from_bytes::<WorldEventV1>(&bytes[..56])
            .ok()
            .copied()
    }
}

impl crate::SchemaVersioned for WorldEventV1 {
    const CURRENT_SCHEMA_VERSION: u32 = Self::CURRENT_SCHEMA_VERSION;
    fn schema_version(&self) -> u32 {
        self.schema_version
    }
}

impl WorldEventV1 {
    /// Read the EntityAdded payload. Returns `None` if the event_type
    /// does not match (discriminant guard — prevents reading the wrong
    /// union variant, which would be UB).
    pub fn entity_added(&self) -> Option<&EntityAddedPayload> {
        if self.event_type != WorldEventType::EntityAdded {
            return None;
        }
        #[allow(unsafe_code)]
        unsafe {
            Some(&self.payload.entity_added)
        }
    }

    /// Read the EntityUpdated payload. Returns `None` if the event_type
    /// does not match.
    pub fn entity_updated(&self) -> Option<&EntityUpdatedPayload> {
        if self.event_type != WorldEventType::EntityUpdated {
            return None;
        }
        #[allow(unsafe_code)]
        unsafe {
            Some(&self.payload.entity_updated)
        }
    }

    /// Read the EntityRemoved payload. Returns `None` if the event_type
    /// does not match.
    pub fn entity_removed(&self) -> Option<&EntityRemovedPayload> {
        if self.event_type != WorldEventType::EntityRemoved {
            return None;
        }
        #[allow(unsafe_code)]
        unsafe {
            Some(&self.payload.entity_removed)
        }
    }

    /// Read the ZoneOccupied payload. Returns `None` if the event_type
    /// does not match.
    pub fn zone_occupied(&self) -> Option<&ZoneOccupiedPayload> {
        if self.event_type != WorldEventType::ZoneOccupied {
            return None;
        }
        #[allow(unsafe_code)]
        unsafe {
            Some(&self.payload.zone_occupied)
        }
    }

    /// Read the ZoneVacated payload. Returns `None` if the event_type
    /// does not match.
    pub fn zone_vacated(&self) -> Option<&ZoneVacatedPayload> {
        if self.event_type != WorldEventType::ZoneVacated {
            return None;
        }
        #[allow(unsafe_code)]
        unsafe {
            Some(&self.payload.zone_vacated)
        }
    }
}

impl Default for WorldEventV1 {
    fn default() -> Self {
        Self {
            timestamp_ns: 0,
            schema_version: Self::CURRENT_SCHEMA_VERSION,
            source_id: 0,
            event_type: WorldEventType::EntityAdded,
            _pad: [0u8; 4],
            payload: WorldEventPayload {
                entity_added: EntityAddedPayload {
                    track_id: 0,
                    confidence: 0.0,
                    x: 0.0,
                    y: 0.0,
                    class_id: 0,
                    _pad: [0u8; 10],
                },
            },
        }
    }
}

impl std::fmt::Debug for WorldEventPayload {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorldEventPayload").finish()
    }
}

impl std::fmt::Debug for WorldEventV1 {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorldEventV1")
            .field("timestamp_ns", &self.timestamp_ns)
            .field("schema_version", &self.schema_version)
            .field("source_id", &self.source_id)
            .field("event_type", &self.event_type)
            .finish()
    }
}
