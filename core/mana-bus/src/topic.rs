//! mana-bus/src/topic.rs — Typed topic handles.
//!
//! The `Topic<T>` type plus the `ServiceKind` trait replace the
//! scattered `format!("{prefix}/Frame")` calls across the codebase.

use std::marker::PhantomData;

use mana_types::alarm::AlarmV1;
use mana_types::attention::AttentionStatusV1;
use mana_types::bed_event::BedEventV1;
use mana_types::clinical_signal::ClinicalSignalV1;
use mana_types::clinical_state::ClinicalStateV1;
use mana_types::ctl::{CtlCommandV1, CtlReplyV1};
use mana_types::detection::DetectionBatchV1;
use mana_types::entity::EntityBatchV1;
use mana_types::event::SceneEventV1;
use mana_types::frame::RawFrameV1;
use mana_types::pose::PoseBatchV1;
use mana_types::pulse::PulseSnapshotV1;
use mana_types::roi_cmd::RoiCommandV1;
use mana_types::scene_msg::SceneMsgV1;
use mana_types::segmentation::SegmentationBatchV1;
use mana_types::staging::body::BodyBatchV1;
use mana_types::world_event::WorldEventV1;

/// Associates a wire type with its service kind (the suffix in `{prefix}/{Kind}`).
///
/// Every `#[repr(C)]` type published on the bus implements this trait so
/// `Topic::<T>::service(prefix)` produces the canonical service name without
/// hardcoded `format!` strings.
pub trait ServiceKind {
    /// PascalCase service suffix, e.g. `"Frame"`, `"Detection"`, `"Pulse"`.
    const KIND: &'static str;
}

/// Register a wire type as a named topic on the bus.
///
/// This is the **single source of truth** for the `ServiceKind::KIND`
/// mapping. Every usage must live in this file so `grep register_topic!`
/// enumerates every topic in the system.  When you add a new wire type,
/// also add its KIND string to `known_topic_names()` below.
///
/// ```ignore
/// register_topic!(RawFrameV1, "Frame");
/// ```
macro_rules! register_topic {
    ($type:ty, $kind:literal) => {
        impl $crate::ServiceKind for $type {
            const KIND: &'static str = $kind;
        }
    };
}

register_topic!(RawFrameV1, "Frame");
register_topic!(DetectionBatchV1, "Detection");
register_topic!(PoseBatchV1, "Pose");
register_topic!(SegmentationBatchV1, "Segmentation");
register_topic!(EntityBatchV1, "Entity");
register_topic!(SceneEventV1, "SceneEvent");
register_topic!(WorldEventV1, "World");
register_topic!(BedEventV1, "BedEvent");
register_topic!(SceneMsgV1, "Scene");
register_topic!(ClinicalSignalV1, "ClinicalSignal");
register_topic!(PulseSnapshotV1, "Pulse");
// HeartbeatV1 intentionally does NOT implement ServiceKind.
// Health services use `{prefix}/Health/{task}` — a namespace with
// per-task heartbeats, not a single `{prefix}/Health` topic.
// Use `Topic::<HeartbeatV1>::from_name(format!("{prefix}/Health/{task}"))`.
register_topic!(CtlCommandV1, "CtlCommand");
register_topic!(CtlReplyV1, "CtlReply");
register_topic!(RoiCommandV1, "RoiCommand");
register_topic!(AlarmV1, "Alarm");
register_topic!(ClinicalStateV1, "ClinicalState");
register_topic!(BodyBatchV1, "Body");
register_topic!(AttentionStatusV1, "AttentionStatus");

#[derive(Debug, Clone)]
pub struct Topic<T> {
    name: String,
    _payload: PhantomData<fn() -> T>,
}

impl<T: ServiceKind> Topic<T> {
    /// Build the canonical service name `{prefix}/{T::KIND}`.
    ///
    /// ```ignore
    /// let topic = Topic::<RawFrameV1>::service("mana");
    /// assert_eq!(topic.name(), "mana/Frame");
    /// ```
    pub fn service(prefix: &str) -> Self {
        Self {
            name: format!("{}/{}", prefix, T::KIND),
            _payload: PhantomData,
        }
    }
}

impl<T> Topic<T> {
    /// Construct a topic from an arbitrary name (used for dynamically-variant
    /// services like `{prefix}/Health/{task}`).
    pub fn from_name(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            _payload: PhantomData,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

// ═══════════════════════════════════════════════════════════
// All production code MUST use `Topic::<T>::service(prefix)`.
// The deprecated `Kind` enum was removed in this changeset.
// ═══════════════════════════════════════════════════════════

/// All known `ServiceKind::KIND` values — the canonical topic suffixes.
///
/// Used by `mana-launch` to validate that `[qos.topics.*]` keys in the
/// launch TOML match actual topics. A typo (e.g. `"entity"` instead of
/// `"Entity"`) resolves to the default QoS instead of the configured one;
/// this list catches that at launch time.
pub fn known_topic_names() -> &'static [&'static str] {
    &[
        RawFrameV1::KIND,          // "Frame"
        DetectionBatchV1::KIND,    // "Detection"
        PoseBatchV1::KIND,         // "Pose"
        SegmentationBatchV1::KIND, // "Segmentation"
        EntityBatchV1::KIND,       // "Entity"
        SceneEventV1::KIND,        // "SceneEvent"
        WorldEventV1::KIND,        // "World"
        BedEventV1::KIND,          // "BedEvent"
        SceneMsgV1::KIND,          // "Scene"
        ClinicalSignalV1::KIND,    // "ClinicalSignal"
        PulseSnapshotV1::KIND,     // "Pulse"
        CtlCommandV1::KIND,        // "CtlCommand"
        CtlReplyV1::KIND,          // "CtlReply"
        RoiCommandV1::KIND,        // "RoiCommand"
        AlarmV1::KIND,             // "Alarm"
        ClinicalStateV1::KIND,     // "ClinicalState"
        BodyBatchV1::KIND,         // "Body"
        AttentionStatusV1::KIND,   // "AttentionStatus"
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! assert_service_kind {
        ($ty:ty, $kind:literal) => {
            let topic = Topic::<$ty>::service("mana");
            assert_eq!(
                topic.name(),
                concat!("mana/", $kind),
                "ServiceKind::KIND mismatch for {}: expected '{}', got '{}'",
                stringify!($ty),
                $kind,
                topic.name().trim_start_matches("mana/")
            );
        };
    }

    #[test]
    fn all_service_kinds_match_expected() {
        assert_service_kind!(RawFrameV1, "Frame");
        assert_service_kind!(DetectionBatchV1, "Detection");
        assert_service_kind!(PoseBatchV1, "Pose");
        assert_service_kind!(SegmentationBatchV1, "Segmentation");
        assert_service_kind!(EntityBatchV1, "Entity");
        assert_service_kind!(SceneEventV1, "SceneEvent");
        assert_service_kind!(WorldEventV1, "World");
        assert_service_kind!(BedEventV1, "BedEvent");
        assert_service_kind!(SceneMsgV1, "Scene");
        assert_service_kind!(ClinicalSignalV1, "ClinicalSignal");
        assert_service_kind!(PulseSnapshotV1, "Pulse");
        assert_service_kind!(CtlCommandV1, "CtlCommand");
        assert_service_kind!(CtlReplyV1, "CtlReply");
        assert_service_kind!(RoiCommandV1, "RoiCommand");
        assert_service_kind!(ClinicalStateV1, "ClinicalState");
        assert_service_kind!(AlarmV1, "Alarm");
        assert_service_kind!(BodyBatchV1, "Body");
        assert_service_kind!(AttentionStatusV1, "AttentionStatus");
    }

    #[test]
    fn from_name_preserves_exact_string() {
        let topic: Topic<()> = Topic::from_name("custom/path/to/service");
        assert_eq!(topic.name(), "custom/path/to/service");
    }
}
