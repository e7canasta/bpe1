//! Event map: mana_fsm::SceneEvent → mana_types::SceneEventV1.
//!
//! Converts internal FSM transition events to the wire-format clinical events
//! that the boundary node publishes to `/SceneEvent`.
//!
//! # Type mapping
//!
//! Well-known clinical transitions are mapped to specific `SceneEventType`
//! variants. All other transitions and alerts fall back to `Custom` with
//! an abbreviated label.
//!
//! | FSM | From | To | SceneEventType |
//! |-----|------|----|---------------|
//! | bed | empty | → sleeping | `PatientInBed` |
//! | bed | empty | → restless | `PatientInBed` |
//! | bed | * | → empty | `PatientLeftBed` |
//! | room_occupancy | * | → empty  | `RoomEmpty` |
//! | room_occupancy | * | → person_present | `PersonEnteredRoom` |
//! | * | * | → multiple | suppressed (idle) |
//!
//! # Label format (Custom fallback)
//!
//! `"<fsm_abbr>:<from_abbr>→<to_abbr>"` — guaranteed to fit in 16 bytes.
//!
//! Abbreviation scheme:
//! - FSM: `room_occupancy`→`room`, `bed`→`bed`, `resident_activity`→`ract`
//! - States: `unknown`→`u`, `empty`→`e`, `person_present`→`pp`, `multiple`→`m`,
//!   `sleeping`→`s`, `restless`→`r`, `trying_to_sit_up`→`tsu`,
//!   `sitting_back`→`sb`, `sitting_edge`→`se`, `standing_edge`→`ste`,
//!   `standing`→`st`, `sitting`→`si`, `lying`→`ly`, `out_of_view`→`oov`,
//!   `crouching`→`cr`, `on_floor`→`of`

use mana_clinical_states::SceneEvent;
use mana_types::event::{CustomData, SceneEventPayload, SceneEventType, SceneEventV1};

use crate::config::{EventMappingConfig, SceneEventTypeMapping};

/// Minimal frame metadata needed to stamp a wire event (`frame_id` + timestamp).
/// Decouples the event mapper from `SceneFrame`: signal-mode has no real scene,
/// only these two fields — and previously fabricated a dummy `SceneMsgV1` just to
/// carry them through. Both input paths build a `FrameMeta` directly now.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FrameMeta {
    pub frame_id: u64,
    pub timestamp_ns: i64,
}

/// Convert a slice of internal `SceneEvent` values into wire-format `SceneEventV1`.
pub fn convert(
    events: &[SceneEvent],
    meta: FrameMeta,
    source_id: u32,
    event_mapping: &EventMappingConfig,
) -> Vec<SceneEventV1> {
    events
        .iter()
        .filter_map(|e| convert_one(e, meta, source_id, event_mapping))
        .collect()
}

fn convert_one(
    event: &SceneEvent,
    meta: FrameMeta,
    source_id: u32,
    event_mapping: &EventMappingConfig,
) -> Option<SceneEventV1> {
    match event {
        SceneEvent::StateChange { fsm, from, to } => {
            // ── Suppress idle-signalling transitions ──
            if to == "multiple" {
                return None;
            }

            // ── Map well-known clinical transitions via config ──
            if let Some(mapping) = clinical_event_mapping(fsm, from, to, event_mapping) {
                return Some(mapped_event(meta, source_id, mapping));
            }

            // ── Custom fallback — write abbreviated label to stack buffer ──
            let mut label_buf = [0u8; 16];
            write_compact_label(&mut label_buf, fsm, from, to);
            Some(build_event(
                meta,
                source_id,
                SceneEventType::Custom,
                &label_buf,
            ))
        }
        SceneEvent::Alert { code, .. } => {
            // Abbreviate known alert codes that exceed 16 bytes.
            let label = abbreviate_alert_code(code);
            let mut buf = [0u8; 16];
            let bytes = label.as_bytes();
            let len = bytes.len().min(16);
            buf[..len].copy_from_slice(&bytes[..len]);
            Some(build_event(meta, source_id, SceneEventType::Custom, &buf))
        }
        SceneEvent::SystemStatus { .. } => {
            // Lifecycle events are not clinical alerts — logged by the node
            tracing::trace!("HSM engine system status event (not forwarded as clinical)");
            None
        }
        // `SceneEvent` is `#[non_exhaustive]` — unknown variants are logged
        // but not silently dropped.
        #[allow(unreachable_patterns)]
        other => {
            tracing::warn!(
                event = ?other,
                "unknown SceneEvent variant — not mapped to SceneEventV1"
            );
            None
        }
    }
}

/// Look up the configured event mapping for an FSM transition.
///
/// Returns a reference (zero-copy) — no allocation for `Custom` labels.
/// Returns `None` if the transition should use a `Custom` compact label instead.
fn clinical_event_mapping<'a>(
    fsm: &str,
    from: &str,
    to: &str,
    mapping: &'a EventMappingConfig,
) -> Option<&'a SceneEventTypeMapping> {
    match fsm {
        "bed" | "bed_0" => match (from, to) {
            ("empty", "sleeping" | "restless") => Some(&mapping.patient_in_bed),
            (_, "empty") => Some(&mapping.patient_left_bed),
            _ => None,
        },
        "room_occupancy" => match (from, to) {
            (_, "empty") => Some(&mapping.room_empty),
            (_, "person_present") if from != "multiple" => Some(&mapping.person_entered_room),
            _ => None,
        },
        _ => None,
    }
}

/// Convert `SceneEventTypeMapping` (policy) to `SceneEventType` (wire).
///
/// This is a manual mapping by design — the two enums live in different crates
/// (`config` vs `mana-types`) and evolve independently. When `SceneEventType`
/// adds a new variant, this match must be updated explicitly rather than
/// silently falling through a wildcard.
impl From<&SceneEventTypeMapping> for SceneEventType {
    fn from(m: &SceneEventTypeMapping) -> Self {
        match m {
            SceneEventTypeMapping::PatientInBed => SceneEventType::PatientInBed,
            SceneEventTypeMapping::PatientLeftBed => SceneEventType::PatientLeftBed,
            SceneEventTypeMapping::PatientEnteredBathroom => SceneEventType::PatientEnteredBathroom,
            SceneEventTypeMapping::PatientLeftBathroom => SceneEventType::PatientLeftBathroom,
            SceneEventTypeMapping::PersonEnteredRoom => SceneEventType::PersonEnteredRoom,
            SceneEventTypeMapping::PersonLeftRoom => SceneEventType::PersonLeftRoom,
            SceneEventTypeMapping::FallDetected => SceneEventType::FallDetected,
            SceneEventTypeMapping::BedCalibrated => SceneEventType::BedCalibrated,
            SceneEventTypeMapping::CameraDisplaced => SceneEventType::CameraDisplaced,
            SceneEventTypeMapping::RoomEmpty => SceneEventType::RoomEmpty,
            SceneEventTypeMapping::Custom(_) => SceneEventType::Custom,
        }
    }
}

/// Build a wire event from a `SceneEventTypeMapping`.
fn mapped_event(meta: FrameMeta, source_id: u32, mapping: &SceneEventTypeMapping) -> SceneEventV1 {
    let mut label_buf = [0u8; 16];
    if let SceneEventTypeMapping::Custom(label) = mapping {
        let bytes = label.as_bytes();
        let len = bytes.len().min(16);
        label_buf[..len].copy_from_slice(&bytes[..len]);
    }
    build_event(meta, source_id, SceneEventType::from(mapping), &label_buf)
}

/// Write a compact label into `buf` guaranteed to fit in 16 bytes.
///
/// Format: `"<fsm_abbr>:<from_abbr>→<to_abbr>"`.
///
/// Abbreviations are chosen so the longest possible combination fits:
/// `"ract:tsu→ste"` = 14 bytes (worst case).
///
/// Returns the number of bytes written. Remaining bytes in `buf` are
/// left as zero (already initialized by caller).
fn write_compact_label(buf: &mut [u8; 16], fsm: &str, from: &str, to: &str) -> usize {
    let f = abbreviate_fsm(fsm);
    let fr = abbreviate_state(from);
    let t = abbreviate_state(to);

    let mut pos = 0;
    for part in [
        f.as_bytes(),
        b":",
        fr.as_bytes(),
        "→".as_bytes(),
        t.as_bytes(),
    ] {
        let end = pos + part.len();
        debug_assert!(end <= 16, "label overflow: {} bytes", end);
        buf[pos..end.min(16)].copy_from_slice(part);
        pos = end.min(16);
    }
    pos
}

fn abbreviate_fsm(name: &str) -> &str {
    match name {
        "room_occupancy" => "room",
        "resident_activity" => "ract",
        "bed" | "bed_0" => "bed",
        "bed_rails" => "rails",
        other if other.len() <= 4 => other,
        _ => &name[..4], // fallback: first 4 chars
    }
}

fn abbreviate_state(state: &str) -> &str {
    match state {
        "unknown" => "u",
        "empty" => "e",
        "person_present" => "pp",
        "multiple" => "m",
        "sleeping" => "s",
        "restless" => "r",
        "trying_to_sit_up" => "tsu",
        "sitting_back" => "sb",
        "sitting_edge" => "se",
        "standing_edge" => "ste",
        "standing" => "st",
        "sitting" => "si",
        "lying" => "ly",
        "crouching" => "cr",
        "on_floor" => "of",
        "out_of_view" => "oov",
        // BedRails safety integrity states
        "safe" => "sf",
        "degraded" => "dg",
        "unsafe" => "us",
        other if other.len() <= 3 => other,
        _ => &state[..state.len().min(3)], // fallback: first 3 chars
    }
}

/// Abbreviate known alert codes that exceed the 16-byte wire limit.
///
/// Short codes (<16 bytes) pass through unchanged. Unknown codes that
/// exceed 16 bytes are truncated — acceptable for custom/debug alerts
/// where perfect fidelity is not required.
fn abbreviate_alert_code(code: &str) -> &str {
    match code {
        // 19 bytes → 6 bytes
        "GETTING_UP_ATTEMPT" => "GET_UP",
        // 22 bytes → 14 bytes
        "RAIL_DOWN_GRACE_EXPIRED" => "RAIL_GRACE_EXP",
        // 20 bytes → 10 bytes
        "RAIL_NIGHT_VIOLATION" => "RAIL_NIGHT",
        // Pass-through for all others (BED_EXIT=8, RAIL_DOWN=9, BED_UNSAFE=10 — all fit)
        other => other,
    }
}

fn build_event(
    meta: FrameMeta,
    source_id: u32,
    event_type: SceneEventType,
    label: &[u8; 16],
) -> SceneEventV1 {
    SceneEventV1 {
        frame_id: meta.frame_id,
        timestamp_ns: meta.timestamp_ns,
        schema_version: SceneEventV1::CURRENT_SCHEMA_VERSION,
        source_id,
        event_type,
        payload: SceneEventPayload {
            custom: CustomData {
                event_label: *label,
                confidence: 1.0,
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty_meta() -> FrameMeta {
        FrameMeta {
            frame_id: 0,
            timestamp_ns: 0,
        }
    }

    fn default_mapping() -> EventMappingConfig {
        EventMappingConfig::default()
    }

    fn convert_default(
        events: &[SceneEvent],
        meta: FrameMeta,
        source_id: u32,
    ) -> Vec<SceneEventV1> {
        convert(events, meta, source_id, &default_mapping())
    }

    // ── Compact label tests ─────────────────────────────────

    /// Helper: write the compact label to a buffer and return it as String.
    fn compact_label_str(fsm: &str, from: &str, to: &str) -> String {
        let mut buf = [0u8; 16];
        let len = write_compact_label(&mut buf, fsm, from, to);
        String::from_utf8_lossy(&buf[..len]).into_owned()
    }

    #[test]
    fn compact_label_fits_in_16_bytes() {
        let label = compact_label_str("resident_activity", "trying_to_sit_up", "standing_edge");
        assert!(
            label.len() <= 16,
            "label '{}' is {} bytes",
            label,
            label.len()
        );
        assert_eq!(label, "ract:tsu→ste");
    }

    #[test]
    fn compact_label_room_occupancy_short() {
        assert_eq!(
            compact_label_str("room_occupancy", "unknown", "person_present"),
            "room:u→pp"
        );
        assert_eq!(
            compact_label_str("room_occupancy", "person_present", "multiple"),
            "room:pp→m"
        );
        assert_eq!(
            compact_label_str("room_occupancy", "unknown", "multiple"),
            "room:u→m"
        );
    }

    #[test]
    fn compact_label_bed_transitions() {
        assert_eq!(compact_label_str("bed", "empty", "sleeping"), "bed:e→s");
        assert_eq!(
            compact_label_str("bed", "sleeping", "trying_to_sit_up"),
            "bed:s→tsu"
        );
        assert_eq!(
            compact_label_str("bed", "trying_to_sit_up", "sitting_back"),
            "bed:tsu→sb"
        );
        assert_eq!(
            compact_label_str("bed", "sitting_back", "sitting_edge"),
            "bed:sb→se"
        );
    }

    // ── Clinical event type tests ────────────────────────────

    #[test]
    fn bed_empty_to_sleeping_is_patient_in_bed() {
        let m = default_mapping();
        assert!(matches!(
            clinical_event_mapping("bed", "empty", "sleeping", &m),
            Some(SceneEventTypeMapping::PatientInBed)
        ));
    }

    #[test]
    fn bed_empty_to_restless_is_patient_in_bed() {
        let m = default_mapping();
        assert!(matches!(
            clinical_event_mapping("bed", "empty", "restless", &m),
            Some(SceneEventTypeMapping::PatientInBed)
        ));
    }

    #[test]
    fn bed_sleeping_to_empty_is_patient_left_bed() {
        let m = default_mapping();
        assert!(matches!(
            clinical_event_mapping("bed", "sleeping", "empty", &m),
            Some(SceneEventTypeMapping::PatientLeftBed)
        ));
    }

    #[test]
    fn room_to_empty_is_room_empty() {
        let m = default_mapping();
        assert!(matches!(
            clinical_event_mapping("room_occupancy", "person_present", "empty", &m),
            Some(SceneEventTypeMapping::RoomEmpty)
        ));
    }

    #[test]
    fn room_to_person_present_is_person_entered_room() {
        let m = default_mapping();
        assert!(matches!(
            clinical_event_mapping("room_occupancy", "unknown", "person_present", &m),
            Some(SceneEventTypeMapping::PersonEnteredRoom)
        ));
    }

    #[test]
    fn room_multiple_to_person_present_is_not_mapped() {
        let m = default_mapping();
        assert!(
            clinical_event_mapping("room_occupancy", "multiple", "person_present", &m).is_none()
        );
    }

    #[test]
    fn unknown_transition_is_none() {
        let m = default_mapping();
        assert!(clinical_event_mapping("bed", "sleeping", "restless", &m).is_none());
    }

    #[test]
    fn custom_event_mapping_overrides_variant() {
        let m = EventMappingConfig {
            patient_in_bed: SceneEventTypeMapping::Custom("MyLieDown".into()),
            ..Default::default()
        };
        assert!(matches!(
            clinical_event_mapping("bed", "empty", "sleeping", &m),
            Some(SceneEventTypeMapping::Custom(ref s)) if s == "MyLieDown"
        ));
    }

    // ── Conversion tests ─────────────────────────────────────

    #[test]
    fn maps_bed_sleeping_to_patient_in_bed() {
        let events = vec![SceneEvent::StateChange {
            fsm: "bed".into(),
            from: "empty".into(),
            to: "sleeping".into(),
        }];
        let meta = empty_meta();
        let result = convert_default(&events, meta, 0x42);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].event_type, SceneEventType::PatientInBed);
        assert_eq!(result[0].source_id, 0x42);
    }

    #[test]
    fn maps_bed_to_empty_as_patient_left_bed() {
        let events = vec![SceneEvent::StateChange {
            fsm: "bed".into(),
            from: "sleeping".into(),
            to: "empty".into(),
        }];
        let meta = empty_meta();
        let result = convert_default(&events, meta, 0x42);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].event_type, SceneEventType::PatientLeftBed);
    }

    #[test]
    fn suppresses_multiple_transition() {
        let events = vec![SceneEvent::StateChange {
            fsm: "room_occupancy".into(),
            from: "person_present".into(),
            to: "multiple".into(),
        }];
        let meta = empty_meta();
        let result = convert_default(&events, meta, 0);
        assert!(
            result.is_empty(),
            "multiple transition should be suppressed"
        );
    }

    #[test]
    fn drops_system_status_events() {
        let events = vec![SceneEvent::SystemStatus {
            mode: "Active".into(),
            health_summary: None,
        }];
        let meta = empty_meta();
        let result = convert_default(&events, meta, 0);
        assert!(result.is_empty());
    }

    #[test]
    fn empty_events_returns_empty_vec() {
        let events: Vec<SceneEvent> = vec![];
        let meta = empty_meta();
        let result = convert_default(&events, meta, 0);
        assert!(result.is_empty());
    }

    #[test]
    fn propagates_source_id() {
        let events = vec![SceneEvent::Alert {
            severity: "info".into(),
            code: "BED_EXIT".into(),
            detail: None,
            shadow: false,
        }];
        let meta = empty_meta();
        let result = convert_default(&events, meta, 0xBEEF);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].source_id, 0xBEEF);
        assert_eq!(result[0].event_type, SceneEventType::Custom);
    }

    #[test]
    fn abbreviates_long_alert_codes() {
        // GETTING_UP_ATTEMPT = 19 bytes, must abbreviate to fit in 16
        let events = vec![SceneEvent::Alert {
            severity: "info".into(),
            code: "GETTING_UP_ATTEMPT".into(),
            detail: None,
            shadow: false,
        }];
        let meta = empty_meta();
        let result = convert_default(&events, meta, 0x42);
        assert_eq!(result.len(), 1);
        let label = result[0].custom_event_label().unwrap();
        let s = String::from_utf8_lossy(label)
            .trim_end_matches('\0')
            .to_string();
        assert_eq!(
            s, "GET_UP",
            "GETTING_UP_ATTEMPT should abbreviate to GET_UP"
        );
    }

    #[test]
    fn short_alert_codes_pass_through() {
        let events = vec![SceneEvent::Alert {
            severity: "info".into(),
            code: "BED_EXIT".into(),
            detail: None,
            shadow: false,
        }];
        let meta = empty_meta();
        let result = convert_default(&events, meta, 0x42);
        assert_eq!(result.len(), 1);
        let label = result[0].custom_event_label().unwrap();
        let s = String::from_utf8_lossy(label)
            .trim_end_matches('\0')
            .to_string();
        assert_eq!(s, "BED_EXIT");
    }

    #[test]
    fn all_alert_code_labels_fit_in_16_bytes() {
        let known_codes = [
            "GETTING_UP_ATTEMPT",
            "BED_EXIT",
            "RAIL_DOWN",
            "BED_UNSAFE",
            "RAIL_DOWN_GRACE_EXPIRED",
            "RAIL_NIGHT_VIOLATION",
        ];
        let meta = empty_meta();
        for code in known_codes {
            let events = vec![SceneEvent::Alert {
                severity: "info".into(),
                code: code.into(),
                detail: None,
                shadow: false,
            }];
            let result = convert_default(&events, meta, 0);
            assert_eq!(result.len(), 1, "alert code '{code}' should convert");
            let label = result[0].custom_event_label().unwrap();
            let s = String::from_utf8_lossy(label)
                .trim_end_matches('\0')
                .to_string();
            assert!(
                s.len() <= 16,
                "abbreviated alert '{code}' → '{s}' is {} bytes (max 16)",
                s.len()
            );
        }
    }
}
