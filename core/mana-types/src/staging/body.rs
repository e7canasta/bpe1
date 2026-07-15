//! BodyPartV1 / BodyBatchV1
//! ===============================================================
//! Body-part primitives published on "mana/Body/{stream}" by the
//! body-state estimator inside mana-track.
//!
//! Each BodyPartV1 carries a geometric primitive (Point, BBox, OBB)
//! with provenance (measured/interpolated/inferred), confidence,
//! and age since last real measurement.
//!
//! Layout is #[repr(C)], Pod, with compile-time size asserts.
//! Schema version: 1 (initial; staging type — may change in MINOR).

use bytemuck::Zeroable;

pub const BODY_CURRENT_SCHEMA_VERSION: u32 = 1;
pub const MAX_BODY_PARTS: usize = 6;

pub mod part {
    pub const HEAD: u8 = 0;
    pub const TORSO: u8 = 1;
    pub const HAND_L: u8 = 2;
    pub const HAND_R: u8 = 3;
    pub const FOOT_L: u8 = 4;
    pub const FOOT_R: u8 = 5;
}

pub mod primitive {
    pub const POINT: u8 = 0;
    pub const BBOX: u8 = 1;
    pub const OBB: u8 = 2;
}

pub mod prov {
    pub const MEASURED: u8 = 0;
    pub const INTERPOLATED: u8 = 1;
    pub const INFERRED_FROM_PRIOR: u8 = 2;
}

// ── BodyPartV1 (44 bytes, align 4) ────────────────────────────
//
//   offset  0: part_id: u8         — PartId discriminant (Head=0, Torso=1, ...)
//   offset  1: primitive_kind: u8  — POINT=0, BBOX=1, OBB=2
//   offset  2: provenance: u8      — MEASURED=0, INTERPOLATED=1, INFERRED=2
//   offset  3: _pad: u8
//   offset  4: confidence: f32     — [0, 1] fused confidence
//   offset  8: age_ms: u32         — ms since last real measurement
//   offset 12: geom: [f32; 8]      — geometry in normalized [0,1] coords:
//     POINT: [x, y, 0, 0, 0, 0, 0, 0]
//     BBOX:  [cx, cy, w, h, 0, 0, 0, 0]
//     OBB:   [cx, cy, w, h, cos_θ, sin_θ, 0, 0]
//   = 44 bytes total

#[derive(Copy, Clone, Debug, Zeroable)]
#[repr(C)]
pub struct BodyPartV1 {
    pub part_id: u8,
    pub primitive_kind: u8,
    pub provenance: u8,
    #[doc(hidden)]
    pub _pad: u8,
    /// Fused confidence [0.0, 1.0].
    ///
    /// **Primary sentinel:** `age_ms == u32::MAX` means **this slot was never
    /// populated** by the estimator — no `estimate()` call ever produced a
    /// value for this part.
    ///
    /// **Secondary sentinel:** `confidence == 0.0` indicates the part either
    /// was never populated OR its interpolation window expired (age exceeded
    /// `max_interpolation_ms`). Consumers MUST gate on `age_ms < u32::MAX`
    /// first, then check `confidence > 0.0` before interpreting `geom`.
    ///
    /// Parts with `age_ms < u32::MAX` and `confidence > 0.0` are valid
    /// estimates. Parts with `age_ms < u32::MAX` and `confidence == 0.0`
    /// are valid but expired (the position may be stale).
    pub confidence: f32,
    pub age_ms: u32,
    pub geom: [f32; 8],
}

/// Compile-time size assert.
const _PART_SZ: [(); 44] = [(); core::mem::size_of::<BodyPartV1>()];

const _: () = assert!(
    core::mem::offset_of!(BodyPartV1, part_id) == 0,
    "ABI BREAK: part_id must stay at offset 0"
);
const _: () = assert!(
    core::mem::offset_of!(BodyPartV1, confidence) == 4,
    "ABI BREAK: confidence must stay at offset 4"
);
const _: () = assert!(
    core::mem::offset_of!(BodyPartV1, age_ms) == 8,
    "ABI BREAK: age_ms must stay at offset 8"
);
const _: () = assert!(
    core::mem::offset_of!(BodyPartV1, geom) == 12,
    "ABI BREAK: geom must stay at offset 12"
);

// BodyPartV1 is #[repr(C)] with only primitive fields — safe for SHM.
unsafe_impl_shm_send!(BodyPartV1, pod);

// ── BodyEntryV1 (272 bytes, align 8) ──────────────────────────
//
//   offset  0: track_id: u64        (8 bytes)
//   offset  8: parts: [BodyPartV1; MAX_BODY_PARTS]  (6 × 44 = 264 bytes)
//   = 272 bytes total

pub const MAX_ENTITIES: usize = 16;
const _: () = assert!(
    MAX_ENTITIES == crate::entity::MAX_ENTITIES,
    "body::MAX_ENTITIES must match entity::MAX_ENTITIES"
);

#[derive(Copy, Clone, Debug, Zeroable)]
#[repr(C)]
pub struct BodyEntryV1 {
    pub track_id: u64,
    /// Fixed-size array of `MAX_BODY_PARTS = 6` body parts.
    /// Unpopulated slots have `age_ms == u32::MAX` (primary sentinel).
    /// Consumers MUST gate on `parts[i].age_ms < u32::MAX` before
    /// interpreting `part_id`, `provenance`, or `geom`.
    pub parts: [BodyPartV1; MAX_BODY_PARTS],
}

const _ENTRY_SZ: [(); 272] = [(); core::mem::size_of::<BodyEntryV1>()];

const _: () = assert!(
    core::mem::offset_of!(BodyEntryV1, track_id) == 0,
    "ABI BREAK: track_id must stay at offset 0"
);
const _: () = assert!(
    core::mem::offset_of!(BodyEntryV1, parts) == 8,
    "ABI BREAK: parts must stay at offset 8"
);

unsafe_impl_shm_send!(BodyEntryV1, pod);

// ── BodyBatchV1 (4384 bytes, align 8) ─────────────────────────
//
//   offset  0: schema_version: u32     (4)
//   offset  4: _pad0: u32              (4)  — align frame_id to 8
//   offset  8: frame_id: u64           (8)
//   offset 16: timestamp_ns: i64       (8)
//   offset 24: entity_count: u32       (4)
//   offset 28: _pad1: u32              (4)  — align entries to 8
//   offset 32: entries: [BodyEntryV1; MAX_ENTITIES]  (16 × 272)
//   = 4384 bytes total

#[derive(Copy, Clone, Debug, Zeroable)]
#[repr(C)]
pub struct BodyBatchV1 {
    pub schema_version: u32,
    #[doc(hidden)]
    pub _pad0: u32,
    pub frame_id: u64,
    pub timestamp_ns: i64,
    pub entity_count: u32,
    #[doc(hidden)]
    pub _pad1: u32,
    pub entries: [BodyEntryV1; MAX_ENTITIES],
}

const _BATCH_SZ: [(); 4384] = [(); core::mem::size_of::<BodyBatchV1>()];

const _: () = assert!(
    match BODY_CURRENT_SCHEMA_VERSION {
        1 => core::mem::size_of::<BodyBatchV1>() == 4384,
        _ => false,
    },
    "BODY_CURRENT_SCHEMA_VERSION ⇔ wire-size coupling violated"
);

const _: () = assert!(
    core::mem::offset_of!(BodyBatchV1, schema_version) == 0,
    "ABI BREAK: schema_version must stay at offset 0"
);
const _: () = assert!(
    core::mem::offset_of!(BodyBatchV1, frame_id) == 8,
    "ABI BREAK: frame_id must stay at offset 8"
);
const _: () = assert!(
    core::mem::offset_of!(BodyBatchV1, timestamp_ns) == 16,
    "ABI BREAK: timestamp_ns must stay at offset 16"
);
const _: () = assert!(
    core::mem::offset_of!(BodyBatchV1, entity_count) == 24,
    "ABI BREAK: entity_count must stay at offset 24"
);
const _: () = assert!(
    core::mem::offset_of!(BodyBatchV1, entries) == 32,
    "ABI BREAK: entries must stay at offset 32"
);

unsafe_impl_shm_send!(BodyBatchV1, pod);

impl Default for BodyBatchV1 {
    fn default() -> Self {
        Self {
            schema_version: BODY_CURRENT_SCHEMA_VERSION,
            _pad0: 0,
            frame_id: 0,
            timestamp_ns: 0,
            entity_count: 0,
            _pad1: 0,
            entries: [BodyEntryV1::default(); MAX_ENTITIES],
        }
    }
}

impl Default for BodyEntryV1 {
    fn default() -> Self {
        Self {
            track_id: 0,
            parts: [BodyPartV1::default(); MAX_BODY_PARTS],
        }
    }
}

impl Default for BodyPartV1 {
    /// Zeroed sentinel: `age_ms == u32::MAX` indicates an unpopulated slot.
    /// `confidence == 0.0` is secondary — it can also mean expired (see
    /// doc on `BodyPartV1.confidence`).
    fn default() -> Self {
        Self {
            part_id: 0,
            primitive_kind: 0,
            provenance: 0,
            _pad: 0,
            confidence: 0.0,
            age_ms: u32::MAX,
            geom: [0.0f32; 8],
        }
    }
}

impl BodyPartV1 {
    pub fn part_id_enum(&self) -> Option<PartId> {
        PartId::from_u8(self.part_id)
    }
    pub fn primitive_kind_enum(&self) -> Option<PrimitiveKind> {
        PrimitiveKind::from_u8(self.primitive_kind)
    }
    pub fn provenance_enum(&self) -> Option<Provenance> {
        Provenance::from_u8(self.provenance)
    }

    #[allow(clippy::field_reassign_with_default)]
    pub fn with_point(
        part_id: PartId,
        x: f32,
        y: f32,
        provenance: Provenance,
        confidence: f32,
        age_ms: u32,
    ) -> Self {
        assert!(
            (0.0..=1.0).contains(&confidence),
            "confidence must be in [0, 1], got {confidence}"
        );
        let mut s = Self::default();
        s.part_id = part_id.to_u8();
        s.primitive_kind = primitive::POINT;
        s.provenance = provenance.to_u8();
        s.confidence = confidence;
        s.age_ms = age_ms;
        s.geom[0] = x;
        s.geom[1] = y;
        s
    }

    #[allow(clippy::too_many_arguments, clippy::field_reassign_with_default)]
    pub fn with_bbox(
        part_id: PartId,
        cx: f32,
        cy: f32,
        w: f32,
        h: f32,
        provenance: Provenance,
        confidence: f32,
        age_ms: u32,
    ) -> Self {
        assert!(
            (0.0..=1.0).contains(&confidence),
            "confidence must be in [0, 1], got {confidence}"
        );
        let mut s = Self::default();
        s.part_id = part_id.to_u8();
        s.primitive_kind = primitive::BBOX;
        s.provenance = provenance.to_u8();
        s.confidence = confidence;
        s.age_ms = age_ms;
        s.geom[0] = cx;
        s.geom[1] = cy;
        s.geom[2] = w;
        s.geom[3] = h;
        s
    }

    #[allow(clippy::too_many_arguments, clippy::field_reassign_with_default)]
    pub fn with_obb(
        part_id: PartId,
        cx: f32,
        cy: f32,
        w: f32,
        h: f32,
        rotation: f32,
        provenance: Provenance,
        confidence: f32,
        age_ms: u32,
    ) -> Self {
        assert!(
            (0.0..=1.0).contains(&confidence),
            "confidence must be in [0, 1], got {confidence}"
        );
        let mut s = Self::default();
        s.part_id = part_id.to_u8();
        s.primitive_kind = primitive::OBB;
        s.provenance = provenance.to_u8();
        s.confidence = confidence;
        s.age_ms = age_ms;
        s.geom[0] = cx;
        s.geom[1] = cy;
        s.geom[2] = w;
        s.geom[3] = h;
        s.geom[4] = rotation.cos();
        s.geom[5] = rotation.sin();
        s
    }

    pub fn point_xy(&self) -> Option<(f32, f32)> {
        if self.primitive_kind == primitive::POINT {
            Some((self.geom[0], self.geom[1]))
        } else {
            None
        }
    }

    pub fn bbox_cxcywh(&self) -> Option<(f32, f32, f32, f32)> {
        if self.primitive_kind == primitive::BBOX {
            Some((self.geom[0], self.geom[1], self.geom[2], self.geom[3]))
        } else {
            None
        }
    }

    pub fn obb_cxcywh_cos_sin(&self) -> Option<(f32, f32, f32, f32, f32, f32)> {
        if self.primitive_kind == primitive::OBB {
            Some((
                self.geom[0],
                self.geom[1],
                self.geom[2],
                self.geom[3],
                self.geom[4],
                self.geom[5],
            ))
        } else {
            None
        }
    }
}

impl BodyBatchV1 {
    pub fn valid_entries(&self) -> &[BodyEntryV1] {
        let count = (self.entity_count as usize).min(MAX_ENTITIES);
        &self.entries[..count]
    }
}

impl crate::SchemaVersioned for BodyBatchV1 {
    const CURRENT_SCHEMA_VERSION: u32 = BODY_CURRENT_SCHEMA_VERSION;
    fn schema_version(&self) -> u32 {
        self.schema_version
    }
}

// ── Discriminant enums ──────────────────────────────────────────

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PartId {
    /// NOTE: `Head = 0` implies a zeroed `BodyPartV1` (unpopulated slot)
    /// has `part_id == Head`. The primary discriminator is `age_ms == u32::MAX`;
    /// `confidence == 0.0` alone is not sufficient (it can also mean expired
    /// interpolation). Always gate on `age_ms < u32::MAX` first.
    Head = 0,
    Torso = 1,
    HandL = 2,
    HandR = 3,
    FootL = 4,
    FootR = 5,
}

impl PartId {
    #[must_use]
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Head),
            1 => Some(Self::Torso),
            2 => Some(Self::HandL),
            3 => Some(Self::HandR),
            4 => Some(Self::FootL),
            5 => Some(Self::FootR),
            _ => None,
        }
    }

    #[must_use]
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Head => "head",
            Self::Torso => "torso",
            Self::HandL => "hand_l",
            Self::HandR => "hand_r",
            Self::FootL => "foot_l",
            Self::FootR => "foot_r",
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum PrimitiveKind {
    Point = 0,
    BBox = 1,
    OBB = 2,
}

impl PrimitiveKind {
    #[must_use]
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Point),
            1 => Some(Self::BBox),
            2 => Some(Self::OBB),
            _ => None,
        }
    }

    #[must_use]
    pub const fn to_u8(self) -> u8 {
        self as u8
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Provenance {
    Measured = 0,
    Interpolated = 1,
    InferredFromPrior = 2,
}

impl Provenance {
    #[must_use]
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::Measured),
            1 => Some(Self::Interpolated),
            2 => Some(Self::InferredFromPrior),
            _ => None,
        }
    }

    #[must_use]
    pub const fn to_u8(self) -> u8 {
        self as u8
    }

    /// Whether this provenance can be used to confirm safety (asymmetry
    /// of evidence: confirmations of "patient safe" require measured data).
    pub const fn can_confirm_safety(self) -> bool {
        matches!(self, Self::Measured)
    }

    /// Whether this provenance is enough to escalate an alert.
    pub const fn can_escalate(self) -> bool {
        true
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Measured => "measured",
            Self::Interpolated => "interpolated",
            Self::InferredFromPrior => "inferred_from_prior",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn body_part_size_is_44() {
        assert_eq!(core::mem::size_of::<BodyPartV1>(), 44);
        assert_eq!(core::mem::align_of::<BodyPartV1>(), 4);
    }

    #[test]
    fn body_entry_size_is_272() {
        assert_eq!(core::mem::size_of::<BodyEntryV1>(), 272);
        assert_eq!(core::mem::align_of::<BodyEntryV1>(), 8);
    }

    #[test]
    fn body_batch_size_is_4384() {
        assert_eq!(core::mem::size_of::<BodyBatchV1>(), 4384);
        assert_eq!(core::mem::align_of::<BodyBatchV1>(), 8);
    }

    #[test]
    fn pads_are_zero_by_default() {
        let bp = BodyPartV1::default();
        assert_eq!(bp._pad, 0);
        let batch = BodyBatchV1::default();
        assert_eq!(batch._pad0, 0);
        assert_eq!(batch._pad1, 0);
    }

    #[test]
    fn batch_valid_entries_clamped() {
        let mut batch = BodyBatchV1::default();
        batch.entity_count = 3;
        let v = batch.valid_entries();
        assert_eq!(v.len(), 3);
        batch.entity_count = 999;
        assert_eq!(batch.valid_entries().len(), MAX_ENTITIES);
    }

    #[test]
    fn part_id_roundtrip() {
        for v in 0..=5u8 {
            let p = PartId::from_u8(v).expect("valid part id");
            assert_eq!(p.to_u8(), v);
        }
        assert_eq!(PartId::from_u8(99), None);
    }

    #[test]
    fn primitive_kind_roundtrip() {
        for v in 0..=2u8 {
            let k = PrimitiveKind::from_u8(v).expect("valid kind");
            assert_eq!(k.to_u8(), v);
        }
        assert_eq!(PrimitiveKind::from_u8(10), None);
    }

    #[test]
    fn provenance_roundtrip() {
        for v in 0..=2u8 {
            let p = Provenance::from_u8(v).expect("valid provenance");
            assert_eq!(p.to_u8(), v);
        }
        assert_eq!(Provenance::from_u8(5), None);
    }

    #[test]
    fn provenance_safety_asymmetry() {
        assert!(Provenance::Measured.can_confirm_safety());
        assert!(!Provenance::Interpolated.can_confirm_safety());
        assert!(!Provenance::InferredFromPrior.can_confirm_safety());
        assert!(Provenance::Measured.can_escalate());
        assert!(Provenance::Interpolated.can_escalate());
        assert!(Provenance::InferredFromPrior.can_escalate());
    }

    #[test]
    fn batch_offset_packed() {
        let batch = BodyBatchV1::default();
        let base = &batch as *const BodyBatchV1 as usize;
        let entries_base = &batch.entries as *const [BodyEntryV1; MAX_ENTITIES] as usize;
        assert_eq!(entries_base - base, 32, "entries must start at offset 32");
    }

    #[test]
    #[should_panic(expected = "confidence")]
    fn with_point_rejects_nan_confidence() {
        BodyPartV1::with_point(PartId::Head, 0.5, 0.5, Provenance::Measured, f32::NAN, 0);
    }

    #[test]
    #[should_panic(expected = "confidence")]
    fn with_bbox_rejects_negative_confidence() {
        BodyPartV1::with_bbox(
            PartId::Head,
            0.5,
            0.5,
            0.1,
            0.1,
            Provenance::Measured,
            -0.1,
            0,
        );
    }

    #[test]
    #[should_panic(expected = "confidence")]
    fn with_obb_rejects_over_one_confidence() {
        BodyPartV1::with_obb(
            PartId::Head,
            0.5,
            0.5,
            0.1,
            0.1,
            0.3,
            Provenance::Measured,
            1.5,
            0,
        );
    }

    #[test]
    fn schema_version_coupled_to_size() {
        assert_eq!(
            BODY_CURRENT_SCHEMA_VERSION, 1,
            "schema_version must be 1 for the current layout"
        );
    }
}
