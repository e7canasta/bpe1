//! WorldEventV1 → SceneEventV1 rule mapping
//! ===================================================================================
//! ADR-013: Clinical rule dialect (event-driven, world model owns state).
//!
//! When rules.source = "world", the clinical component subscribes to /World and
//! maps WorldEventV1 events directly to SceneEventV1 — no per-frame polling,
//! no hysteresis. The world model's entity lifecycle and confidence decay
//! already provide the confirmation signal.
//!
//! Each clinical rule declares on_enter / on_exit labels (BC-001, v0.12.0).
//! Events are published as SceneEventType::Custom with the label in CustomData.

use crate::config::{encode_label, ClinicalRule};
use mana_types::event::*;
use mana_types::world_event::{WorldEventType, WorldEventV1};

/// Evaluate a batch of WorldEventV1 events against clinical rules.
///
/// Returns SceneEventV1 events to publish on /SceneEvent.
/// The world model has already confirmed zone occupancy (via SceneMsgV1 processing
/// and entity lifecycle), so this is a pure mapping with zero hysteresis state.
pub fn evaluate_world(
    world_events: &[WorldEventV1],
    rules: &[(ClinicalRule, /* rule_index */ usize)],
    world_zones: &[String],
    source_id: u32,
) -> Vec<SceneEventV1> {
    let mut events = Vec::new();

    for we in world_events {
        match we.event_type {
            WorldEventType::ZoneOccupied => {
                let payload = we
                    .zone_occupied()
                    .expect("ZoneOccupied discriminant already matched");
                let zi = payload.zone_index as usize;
                let zone_name = world_zones.get(zi);
                if let Some((rule, _)) = rules
                    .iter()
                    .find(|(r, _)| zone_name.is_some_and(|n| r.zone.as_str() == n.as_str()))
                {
                    let label = encode_label(&rule.on_enter);
                    events.push(SceneEventV1::from_custom(
                        &label,
                        0,
                        we.timestamp_ns,
                        payload.confidence,
                        source_id,
                    ));
                }
            }
            WorldEventType::ZoneVacated => {
                let payload = we
                    .zone_vacated()
                    .expect("ZoneVacated discriminant already matched");
                let zi = payload.zone_index as usize;
                let zone_name = world_zones.get(zi);
                if let Some((rule, _)) = rules
                    .iter()
                    .find(|(r, _)| zone_name.is_some_and(|n| r.zone.as_str() == n.as_str()))
                {
                    let label = encode_label(&rule.on_exit);
                    events.push(SceneEventV1::from_custom(
                        &label,
                        0,
                        we.timestamp_ns,
                        payload.confidence,
                        source_id,
                    ));
                }
            }
            WorldEventType::EntityRemoved => {
                // The world model always emits ZoneVacated BEFORE EntityRemoved.
                // If we see EntityRemoved without a prior ZoneVacated, it's a bug
                // in the world model — trace it but don't fire false clinical exits.
                let track_id = we
                    .entity_removed()
                    .expect("EntityRemoved discriminant already matched")
                    .track_id;
                tracing::trace!(
                    track_id,
                    "EntityRemoved — ZoneVacated should have preceded this (invariant check)"
                );
            }
            _ => {
                // EntityAdded, EntityUpdated, WorldSnapshot — not clinically relevant
            }
        }
    }

    events
}

#[cfg(test)]
mod tests {
    use super::*;
    use mana_types::world_event::{
        EntityRemovedPayload, WorldEventPayload, ZoneOccupiedPayload, ZoneVacatedPayload,
    };

    fn make_world_event(event_type: WorldEventType, zone_index: u8) -> WorldEventV1 {
        WorldEventV1 {
            timestamp_ns: 1_000_000_000,
            schema_version: WorldEventV1::CURRENT_SCHEMA_VERSION,
            source_id: 42,
            event_type,
            _pad: [0u8; 4],
            payload: match event_type {
                WorldEventType::ZoneOccupied => WorldEventPayload {
                    zone_occupied: ZoneOccupiedPayload {
                        track_id: 7,
                        zone_index,
                        _pad1: [0u8; 3],
                        dwell_time_secs: 5.0,
                        confidence: 0.85,
                        _pad2: [0u8; 12],
                    },
                },
                WorldEventType::ZoneVacated => WorldEventPayload {
                    zone_vacated: ZoneVacatedPayload {
                        track_id: 7,
                        zone_index,
                        _pad1: [0u8; 3],
                        dwell_time_secs: 0.0,
                        confidence: 0.85,
                        _pad2: [0u8; 12],
                    },
                },
                WorldEventType::EntityRemoved => WorldEventPayload {
                    entity_removed: EntityRemovedPayload {
                        track_id: 7,
                        reason: 0,
                        _pad: [0u8; 23],
                    },
                },
                _ => WorldEventPayload {
                    entity_removed: EntityRemovedPayload {
                        track_id: 0,
                        reason: 0,
                        _pad: [0u8; 23],
                    },
                },
            },
        }
    }

    fn rule(zone: &str, on_enter: &str, on_exit: &str) -> ClinicalRule {
        ClinicalRule {
            zone: zone.into(),
            on_enter: on_enter.into(),
            on_exit: on_exit.into(),
            entry_confirm_secs: 1.0,
            exit_confirm_secs: 1.0,
            require_poi: false,
            exit_attempt_label: String::new(),
            exit_attempt_confirm_secs: 1.0,
            dwell_event_label: String::new(),
            dwell_event_secs: 0.0,
            edge_risk_label: String::new(),
            edge_risk_threshold: 0.15,
            edge_risk_secs: 5.0,
            require_head_in_bed: false,
            visitor_enter_label: String::new(),
            visitor_leave_label: String::new(),
            visitor_confirm_frames: 10,
        }
    }

    #[test]
    fn zone_occupied_maps_to_custom_entry_event() {
        let rules = vec![(rule("bed", "InBed", "OutBed"), 0)];
        let zones = vec!["bed".to_string()];
        let we = make_world_event(WorldEventType::ZoneOccupied, 0);
        let events = evaluate_world(&[we], &rules, &zones, 0);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, SceneEventType::Custom);
        assert_eq!(
            events[0].custom_event_label().map(|l| &l[..5]),
            Some(&b"InBed"[..])
        );
    }

    #[test]
    fn zone_vacated_maps_to_custom_exit_event() {
        let rules = vec![(rule("bathroom", "InBath", "OutBath"), 1)];
        let zones = vec!["bed".to_string(), "bathroom".to_string()];
        let we = make_world_event(WorldEventType::ZoneVacated, 1);
        let events = evaluate_world(&[we], &rules, &zones, 0);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, SceneEventType::Custom);
        assert_eq!(
            events[0].custom_event_label().map(|l| &l[..7]),
            Some(&b"OutBath"[..])
        );
    }

    #[test]
    fn zone_index_out_of_bounds_no_panic() {
        let rules = vec![(rule("bed", "InBed", "OutBed"), 0)];
        let zones = vec!["bed".to_string()];
        let we = make_world_event(WorldEventType::ZoneOccupied, 99);
        let events = evaluate_world(&[we], &rules, &zones, 0);
        assert!(events.is_empty());
    }

    #[test]
    fn entity_removed_does_not_fire_clinical_events() {
        let rules = vec![
            (rule("bed", "InBed", "OutBed"), 0),
            (rule("bathroom", "InBath", "OutBath"), 1),
        ];
        let zones = vec!["bed".to_string(), "bathroom".to_string()];
        let we = make_world_event(WorldEventType::EntityRemoved, 0);
        let events = evaluate_world(&[we], &rules, &zones, 0);
        assert!(events.is_empty());
    }
}
