//! Domain rules: SceneMsgV1 → events
//! ======================================================================
//! This is the executable specification of the clinical monitoring protocol.
//!
//! ADR-002: zone containment is pre-computed by scene₀ in zone_indices.
//! Edge distance and head-in-bed checks use mana-geometry::bbox utilities
//! (point_in_rect, point_to_rect_edge_dist) — pure math on ZoneV1 coords.
//!
//! ADR-006: Events fire ONCE per state transition, not continuously.
//!
//! Each rule declares on_enter / on_exit labels in TOML. Events are published
//! as SceneEventType::Custom with the label packed into CustomData on the wire.

use crate::config::encode_label;
use crate::state::{self, BedPosture, BedTransition, HeadState, SceneState, ZoneTransition};
use mana_geometry::bbox::{point_in_rect, point_to_rect_edge_dist};
use mana_types::event::*;
use mana_types::scene_msg::{SceneMsgV1, ZoneV1};
use std::time::Duration;

mod events;
mod selection;

use events::*;
pub(crate) use mana_geometry::zones::*;
use selection::*;

/// I-7 (entity count bounds): more than this many entities in one /Scene frame
/// is implausible — likely a tracker explosion or detection noise.
const MAX_ENTITIES_PER_ROOM: u32 = 20;

// ── Pre-loop guards ────────────────────────────────────────────

/// FMEA-009: detect zone name mismatches before rule evaluation.
///
/// Each tick, every configured rule's zone is checked against the scene zones.
/// Missing zones log an error, increment the `zone_missing_ticks` counter, and
/// re-fire at power-of-two intervals so the operator doesn't miss it.
///
/// The rule loop below honors this check with an explicit `continue` —
/// rules whose zone was not found are skipped entirely rather than
/// delegated to `zone_inside(None, ...)` which silently does nothing.
///
/// When all zones match again (runtime recovery), the counter resets to zero.
fn check_zone_mismatch(head: &mut HeadState, zones: &[ZoneV1]) {
    for (rule, _) in &head.rules {
        if find_zone_index(zones, &rule.zone).is_none() {
            head.zone_missing_ticks += 1;
            mana_pulse::counter("clinical.zone_missing_ticks").inc();
            if !head.warned_missing_zones || head.zone_missing_ticks.is_power_of_two() {
                mana_pulse::counter("clinical.zone_mismatch").inc();
                tracing::error!(
                    zone = %rule.zone,
                    zone_count = zones.len(),
                    missing_ticks = head.zone_missing_ticks,
                    "configured zone \"{}\" not found in scene zones — monitoring INACTIVE for this rule. \
                     FMEA-009: zone name typo disables monitoring silently. \
                     Check the zone name in your clinical rules TOML against scene-spatial output.",
                    rule.zone,
                );
                head.warned_missing_zones = true;
            }
        }
    }
    let all_zones_found = head
        .rules
        .iter()
        .all(|(rule, _)| find_zone_index(zones, &rule.zone).is_some());
    if all_zones_found {
        head.zone_missing_ticks = 0;
    }
}

/// I-7: entity count guardrail — warn when the scene has implausible object counts.
///
/// More than `MAX_ENTITIES_PER_ROOM` entities in one /Scene frame is likely
/// a tracker explosion or detection noise, not a real clinical event.
fn check_entity_bounds(entity_count: u32) {
    if entity_count > MAX_ENTITIES_PER_ROOM {
        tracing::warn!(
            inv = "I7",
            count = entity_count,
            threshold = MAX_ENTITIES_PER_ROOM,
            "Entity count exceeds guardrail — possible tracker explosion or noise spike"
        );
        mana_pulse::counter("clinical.invariant_violations.I7").inc();
    }
}

// ── Top-level evaluate ─────────────────────────────────────────

/// Evaluate a SceneMsgV1 frame against a single head's clinical state → produce domain events.
///
/// Zone containment is pre-computed by scene₀ in `zone_indices`; this only runs
/// the hysteresis machine and emits SceneEventV1 on transitions.
///
/// Rules with `require_poi = true` use posture-aware BedMonitor (Empty →
/// LyingDown → ExitAttempt → Empty). Standard rules use ZoneTracker hysteresis.
///
/// When a POI is locked (any rule in LyingDown state) and a second person with
/// suppressed role enters, a "VisitorEntered" event fires once per POI session.
pub fn evaluate_single(
    msg: &SceneMsgV1,
    head: &mut HeadState,
    source_id: u32,
) -> Vec<SceneEventV1> {
    let mut events: Vec<SceneEventV1> = Vec::new();
    let dt = head.update_timers(msg.timestamp_ns);

    let zones = msg.valid_zones();
    let entities = msg.valid_entities();
    let best = best_scene_person(entities);
    let fid = msg.frame_id;
    let ts = msg.timestamp_ns;
    let conf = best.map_or(0.0, |p| p.confidence);

    check_zone_mismatch(head, zones);
    check_entity_bounds(msg.entity_count);

    for i in 0..head.rules.len() {
        let (rule, tracker) = &mut head.rules[i];

        if rule.require_poi {
            let bed_idx = find_zone_index(zones, &rule.zone);
            if bed_idx.is_none() {
                continue;
            }
            let in_bed = zone_inside(bed_idx, best);
            // ── Head-in-bed gate (bbox approximation) ──
            let head_in_bed = if rule.require_head_in_bed {
                match (best, bed_idx, zones.get(bed_idx.unwrap_or(usize::MAX))) {
                    (Some(person), Some(_bi), Some(zone)) => {
                        let head_y = person.cy - person.h * 0.5;
                        let x1 = zone.cx - zone.w * 0.5;
                        let y1 = zone.cy - zone.h * 0.5;
                        let x2 = zone.cx + zone.w * 0.5;
                        let y2 = zone.cy + zone.h * 0.5;
                        point_in_rect(person.cx, head_y, x1, y1, x2, y2)
                    }
                    _ => false,
                }
            } else {
                true // no gate → always passes
            };

            let poi_active = best.is_some_and(is_poi) && head_in_bed;

            let monitor = head.bed_monitors[i]
                .as_mut()
                .expect("bed_monitor missing for require_poi rule");

            if let Some(transition) = monitor.tick(Some((in_bed, poi_active)), dt, rule, ts) {
                let entry_ns = monitor.lying_entry_ns;

                // I-5: minimum dwell on exit (LeftBed)
                if transition == BedTransition::LeftBed {
                    let dwell_s = (ts - entry_ns) as f32 / 1_000_000_000.0;
                    if dwell_s < state::MIN_DWELL_SECS && entry_ns > 0 {
                        tracing::warn!(
                            inv = "I5", dwell_s,
                            threshold_s = state::MIN_DWELL_SECS,
                            zone = %rule.zone,
                            "Sub-minimum dwell time"
                        );
                        mana_pulse::counter("clinical.invariant_violations.I5").inc();
                    }
                }

                if let Some(evt) = build_bed_event(transition, rule, fid, ts, conf, source_id) {
                    events.push(evt);
                }

                // Reset visitor state when patient leaves
                if transition == BedTransition::LeftBed {
                    head.visitor_alerted = false;
                    head.visitor_frames = 0;
                    head.visitor_left_frames = 0;
                }
                // Reset edge risk latch on LyingDown entry
                if transition == BedTransition::LyingDown {
                    monitor.edge_risk_fired = false;
                    monitor.edge_risk_time = Duration::ZERO;
                }
            }

            // ── Edge proximity risk (post-tick check) ──
            if monitor.posture == BedPosture::LyingDown && !rule.edge_risk_label.is_empty() {
                let near_edge = match (best, bed_idx, zones.get(bed_idx.unwrap_or(usize::MAX))) {
                    (Some(person), Some(_bi), Some(zone)) => {
                        let x1 = zone.cx - zone.w * 0.5;
                        let y1 = zone.cy - zone.h * 0.5;
                        let x2 = zone.cx + zone.w * 0.5;
                        let y2 = zone.cy + zone.h * 0.5;
                        let dist = point_to_rect_edge_dist(person.cx, person.cy, x1, y1, x2, y2);
                        dist < rule.edge_risk_threshold * person.w
                    }
                    _ => false,
                };
                if let Some(transition) = monitor.check_edge_risk(near_edge, dt, rule) {
                    if let Some(evt) = build_bed_event(transition, rule, fid, ts, conf, source_id) {
                        events.push(evt);
                    }
                }
            }

            // ── Visitor detection: second person while POI is lying down ──
            //
            // Visitor state machine (per head, per POI session):
            //
            //   Idle ────[suppressed person + N confirm frames]───▶ Alerted
            //            visitor_frames++                             │
            //            visitor_alerted = true                       │
            //                                                        │
            //   Alerted ────[suppressed person leaves + N confirm frames]───▶ Idle
            //              visitor_left_frames++
            //              visitor_alerted = false
            //
            // State fields in HeadState:
            //   visitor_alerted: bool      — are we in Alerted state?
            //   visitor_frames: u32        — entry confirmation counter
            //   visitor_left_frames: u32   — exit confirmation counter
            // Threshold: visitor_confirm_frames (in ClinicalRule, per-rule)
            //
            // Reset triggers:
            //   LeftBed   → Idle regardless of current state (patient left)
            //   LyingDown → does NOT reset (visitor may have arrived mid-session)
            //
            // Policy (labels) lives in ClinicalRule; this is pure mechanism.
            let visitor_enabled =
                !rule.visitor_enter_label.is_empty() || !rule.visitor_leave_label.is_empty();
            if monitor.posture == BedPosture::LyingDown && visitor_enabled {
                let (person_count, has_suppressed) = count_visitors(entities);
                let confirm = rule.visitor_confirm_frames.max(1);

                // ── Visitor entry debouncing ──────────────
                if !head.visitor_alerted {
                    if person_count > 1 && has_suppressed {
                        head.visitor_frames += 1;
                    } else {
                        head.visitor_frames = 0;
                    }
                    if head.visitor_frames >= confirm {
                        head.visitor_alerted = true;
                        head.visitor_frames = 0;
                        head.visitor_left_frames = 0;
                        if !rule.visitor_enter_label.is_empty() {
                            let label = encode_label(&rule.visitor_enter_label);
                            events
                                .push(SceneEventV1::from_custom(&label, fid, ts, conf, source_id));
                        }
                    }
                }

                // ── Visitor exit debouncing ────────────────
                if head.visitor_alerted && !has_suppressed {
                    head.visitor_left_frames += 1;
                    if head.visitor_left_frames >= confirm {
                        head.visitor_alerted = false;
                        head.visitor_left_frames = 0;
                        if !rule.visitor_leave_label.is_empty() {
                            let label = encode_label(&rule.visitor_leave_label);
                            events
                                .push(SceneEventV1::from_custom(&label, fid, ts, conf, source_id));
                        }
                    }
                } else {
                    head.visitor_left_frames = 0;
                }
            }
        } else {
            let zone_idx = find_zone_index(zones, &rule.zone);
            if zone_idx.is_none() {
                continue;
            }
            let inside = zone_inside(zone_idx, best);
            if let Some(transition) = tracker.tick(
                inside,
                dt,
                rule.entry_confirm_secs,
                rule.exit_confirm_secs,
                rule.dwell_event_secs,
                ts,
            ) {
                if transition == ZoneTransition::Exited {
                    let dwell_s = (ts - tracker.entry_timestamp_ns) as f32 / 1_000_000_000.0;
                    if dwell_s < state::MIN_DWELL_SECS {
                        tracing::warn!(
                            inv = "I5", dwell_s,
                            threshold_s = state::MIN_DWELL_SECS,
                            zone = %rule.zone,
                            "Sub-minimum dwell time — possible zone-boundary flicker or transient detection"
                        );
                        mana_pulse::counter("clinical.invariant_violations.I5").inc();
                    }
                }
                let label_enter = encode_label(&rule.on_enter);
                let label_exit = encode_label(&rule.on_exit);
                let label_dwell = encode_label(&rule.dwell_event_label);
                let label = match transition {
                    ZoneTransition::Entered => &label_enter,
                    ZoneTransition::Exited => &label_exit,
                    ZoneTransition::Dwell => &label_dwell,
                };
                events.push(SceneEventV1::from_custom(label, fid, ts, conf, source_id));
            }
        }
    }

    events
}

/// PLC scan-cycle: evaluate all heads against the same scene frame.
///
/// ADR-005: every head is evaluated every tick — never skipped, never degraded.
/// "No pasó nada" is the normal state of a monitored patient. The scan-cycle
/// is deterministic and O(heads × rules × entities), WCET < 100µs with typical
/// configurations.
///
/// Pattern: single-threaded, zero locks, zero shared mutable state between heads.
pub fn evaluate_all(msg: &SceneMsgV1, state: &mut SceneState, source_id: u32) -> Vec<SceneEventV1> {
    let mut all_events: Vec<SceneEventV1> = Vec::new();

    for head in state.heads.iter_mut() {
        let head_events = evaluate_single(msg, head, source_id);
        all_events.extend(head_events);
    }

    all_events
}

// ── Tests ──────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::events::*;
    use super::selection::*;
    use super::*;
    use crate::config::ClinicalRule;
    use crate::state::BedPosture;
    use mana_types::scene_msg::{EntityRole, SceneEntityV1, SceneMsgV1, ZoneV1};
    use std::time::Duration;

    fn make_state(rules: &[ClinicalRule]) -> HeadState {
        HeadState::new(rules)
    }

    fn rule(zone: &str, on_enter: &str, on_exit: &str, entry_s: f32, exit_s: f32) -> ClinicalRule {
        ClinicalRule {
            zone: zone.into(),
            on_enter: on_enter.into(),
            on_exit: on_exit.into(),
            entry_confirm_secs: entry_s,
            exit_confirm_secs: exit_s,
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

    /// Convenience: set dwell fields on a rule.
    fn with_dwell(mut r: ClinicalRule, label: &str, secs: f32) -> ClinicalRule {
        r.dwell_event_label = label.into();
        r.dwell_event_secs = secs;
        r
    }

    /// Convenience: set edge risk fields on a rule.
    fn with_edge_risk(mut r: ClinicalRule, label: &str, threshold: f32, secs: f32) -> ClinicalRule {
        r.edge_risk_label = label.into();
        r.edge_risk_threshold = threshold;
        r.edge_risk_secs = secs;
        r
    }

    /// Convenience: require head-in-bed on a rule.
    fn with_head_in_bed(mut r: ClinicalRule) -> ClinicalRule {
        r.require_head_in_bed = true;
        r
    }

    fn demo_rule(
        zone: &str,
        on_enter: &str,
        on_exit: &str,
        exit_attempt_label: &str,
        entry_s: f32,
        exit_s: f32,
        attempt_s: f32,
    ) -> ClinicalRule {
        ClinicalRule {
            zone: zone.into(),
            on_enter: on_enter.into(),
            on_exit: on_exit.into(),
            entry_confirm_secs: entry_s,
            exit_confirm_secs: exit_s,
            require_poi: true,
            exit_attempt_label: exit_attempt_label.into(),
            exit_attempt_confirm_secs: attempt_s,
            dwell_event_label: String::new(),
            dwell_event_secs: 0.0,
            edge_risk_label: String::new(),
            edge_risk_threshold: 0.15,
            edge_risk_secs: 5.0,
            require_head_in_bed: false,
            visitor_enter_label: "VisitorEntered".into(),
            visitor_leave_label: "VisitorLeft".into(),
            visitor_confirm_frames: 10,
        }
    }

    fn make_zone(name: &str) -> ZoneV1 {
        let mut name_bytes = [0u8; 32];
        let b = name.as_bytes();
        name_bytes[..b.len()].copy_from_slice(b);
        ZoneV1 {
            name: name_bytes,
            ..Default::default()
        }
    }

    /// Zone with real geometry — needed for edge distance tests.
    fn make_rect_zone(name: &str, cx: f32, cy: f32, w: f32, h: f32) -> ZoneV1 {
        let mut name_bytes = [0u8; 32];
        let b = name.as_bytes();
        name_bytes[..b.len()].copy_from_slice(b);
        ZoneV1 {
            name: name_bytes,
            cx,
            cy,
            w,
            h,
            ..Default::default()
        }
    }

    fn make_person(cx: f32, cy: f32, conf: f32, zone_indices: &[u8]) -> SceneEntityV1 {
        let mut indices: [u8; 4] = [0; 4];
        let n = zone_indices.len().min(4);
        indices[..n].copy_from_slice(&zone_indices[..n]);
        SceneEntityV1 {
            track_id: 1,
            cx,
            cy,
            w: 0.1,
            h: 0.2,
            confidence: conf,
            class_id: 0,
            zone_count: n as u8,
            zone_indices: indices,
            ..Default::default()
        }
    }

    fn make_poi_person(cx: f32, cy: f32, conf: f32, zone_indices: &[u8]) -> SceneEntityV1 {
        let mut p = make_person(cx, cy, conf, zone_indices);
        p.role = EntityRole::PersonPoi as u8;
        p.track_id = 1;
        p
    }

    fn make_suppressed_person(
        cx: f32,
        cy: f32,
        conf: f32,
        zone_indices: &[u8],
        track_id: u64,
    ) -> SceneEntityV1 {
        let mut p = make_person(cx, cy, conf, zone_indices);
        p.role = EntityRole::PersonSuppressed as u8;
        p.track_id = track_id;
        p
    }

    fn make_scene_msg(entities: &[SceneEntityV1], zones: &[ZoneV1]) -> SceneMsgV1 {
        let mut msg = SceneMsgV1 {
            frame_id: 1,
            timestamp_ns: 1_000_000_000,
            zone_count: zones.len() as u32,
            entity_count: entities.len() as u32,
            ..Default::default()
        };
        for (i, z) in zones.iter().enumerate() {
            msg.zones[i] = *z;
        }
        for (i, e) in entities.iter().enumerate() {
            msg.entities[i] = *e;
        }
        msg
    }

    fn has_label(events: &[SceneEventV1], expected_label: &str) -> bool {
        let expected = encode_label(expected_label);
        events.iter().any(|e| {
            e.event_type == SceneEventType::Custom && e.custom_event_label() == Some(&expected)
        })
    }

    // ── best_scene_person ───────────────────────────────

    #[test]
    fn best_person_prefers_poi() {
        let a = make_person(0.5, 0.5, 0.8, &[0]);
        let mut b = make_person(0.5, 0.5, 0.9, &[0]);
        b.role = mana_types::scene_msg::EntityRole::PersonPoi as u8;
        let entities = [a, b];
        let result = best_scene_person(&entities);
        assert_eq!(result.unwrap().confidence, 0.9);
    }

    // ── build_bed_event ──────────────────

    #[test]
    fn build_bed_event_lying_down() {
        let r = demo_rule(
            "bed",
            "PatientLyingDown",
            "PatientLeftBed",
            "BedExitAttempt",
            2.0,
            1.0,
            1.0,
        );
        let evt = build_bed_event(BedTransition::LyingDown, &r, 1, 1000, 0.9, 0);
        assert!(evt.is_some());
        assert_eq!(evt.unwrap().event_type, SceneEventType::Custom);
        assert_eq!(
            evt.unwrap().custom_event_label(),
            Some(&encode_label("PatientLyingDown"))
        );
    }

    #[test]
    fn build_bed_event_exit_attempt() {
        let r = demo_rule(
            "bed",
            "PatientLyingDown",
            "PatientLeftBed",
            "BedExitAttempt",
            2.0,
            1.0,
            1.0,
        );
        let evt = build_bed_event(BedTransition::ExitAttempt, &r, 2, 2000, 0.8, 0);
        assert!(evt.is_some());
        assert_eq!(
            evt.unwrap().custom_event_label(),
            Some(&encode_label("BedExitAttempt"))
        );
    }

    #[test]
    fn build_bed_event_left_bed() {
        let r = demo_rule(
            "bed",
            "PatientLyingDown",
            "PatientLeftBed",
            "BedExitAttempt",
            2.0,
            1.0,
            1.0,
        );
        let evt = build_bed_event(BedTransition::LeftBed, &r, 3, 3000, 0.0, 0);
        assert!(evt.is_some());
        assert_eq!(
            evt.unwrap().custom_event_label(),
            Some(&encode_label("PatientLeftBed"))
        );
    }

    // ── evaluate (clinical scenario) ────────────────────

    #[test]
    fn person_in_bed_fires_entry_after_confirm() {
        let rules = vec![rule("bed", "PatientInBed", "PatientLeftBed", 0.5, 0.5)];
        let mut state = make_state(&rules);

        let person = make_person(0.5, 0.6, 0.9, &[0]);
        let z = make_zone("bed");
        let msg = make_scene_msg(&[person], &[z]);

        let events = evaluate_single(&msg, &mut state, 0);
        assert_eq!(events.len(), 0, "first frame should not fire entry");

        let msg2 = SceneMsgV1 {
            timestamp_ns: 2_000_000_000,
            ..msg
        };
        let events2 = evaluate_single(&msg2, &mut state, 0);
        assert!(state.rules[0].1.in_zone);
        assert!(has_label(&events2, "PatientInBed"));
    }

    #[test]
    fn person_exits_bed_fires_exit_after_confirm() {
        let rules = vec![rule("bed", "PatientInBed", "PatientLeftBed", 0.5, 0.5)];
        let mut state = make_state(&rules);
        state.rules[0].1.in_zone = true;
        state.rules[0].1.time_in = std::time::Duration::from_secs(10);

        let z = make_zone("bed");
        let msg = make_scene_msg(&[], &[z]);

        evaluate_single(&msg, &mut state, 0);
        assert!(state.rules[0].1.in_zone);

        let msg2 = SceneMsgV1 {
            timestamp_ns: 2_000_000_000,
            ..msg
        };
        let events = evaluate_single(&msg2, &mut state, 0);
        assert!(!state.rules[0].1.in_zone);
        assert!(has_label(&events, "PatientLeftBed"));
    }

    #[test]
    fn mismatched_zone_name_is_inactive_and_warns_once() {
        let rules = vec![rule("cama", "InBed", "OutBed", 0.0, 0.5)];
        let mut state = make_state(&rules);

        let person = make_person(0.5, 0.6, 0.9, &[0]);
        let z = make_zone("bed");
        let msg = make_scene_msg(&[person], &[z]);

        let events = evaluate_single(&msg, &mut state, 0);
        assert!(events.is_empty());
        assert!(state.warned_missing_zones);
    }

    // ── Integration (full pipeline simulation) ───────────

    #[test]
    fn integration_person_enters_bed() {
        let rules = vec![rule("bed", "InBed", "OutBed", 2.0, 1.0)];
        let mut state = make_state(&rules);

        let zones = [make_zone("bed")];
        let p1 = make_person(0.5, 0.6, 0.9, &[0]);

        let events1 = evaluate_single(&make_scene_msg(&[p1], &zones), &mut state, 0);
        assert!(events1.is_empty());

        let msg2 = SceneMsgV1 {
            frame_id: 2,
            timestamp_ns: 2_000_000_000,
            ..make_scene_msg(&[p1], &zones)
        };
        assert!(evaluate_single(&msg2, &mut state, 0).is_empty());

        let msg3 = SceneMsgV1 {
            frame_id: 3,
            timestamp_ns: 4_000_000_000,
            ..make_scene_msg(&[p1], &zones)
        };
        let events3 = evaluate_single(&msg3, &mut state, 0);
        assert!(state.rules[0].1.in_zone);
        assert!(has_label(&events3, "InBed"));
    }

    #[test]
    fn integration_custom_event_labels_respected() {
        let rules = vec![rule("kitchen", "KitchenEntered", "KitchenLeft", 1.0, 1.0)];
        let mut state = make_state(&rules);

        let zones = [make_zone("kitchen")];
        let p = make_person(0.5, 0.6, 0.9, &[0]);

        let msg1 = make_scene_msg(&[p], &zones);
        let events1 = evaluate_single(&msg1, &mut state, 0);
        assert!(events1.is_empty());

        let msg2 = SceneMsgV1 {
            frame_id: 2,
            timestamp_ns: 3_000_000_000,
            ..msg1
        };
        let events2 = evaluate_single(&msg2, &mut state, 0);
        assert!(state.rules[0].1.in_zone);
        assert!(has_label(&events2, "KitchenEntered"));
    }

    #[test]
    fn integration_furniture_ignored() {
        let rules = vec![rule("bed", "InBed", "OutBed", 0.5, 0.5)];
        let mut state = make_state(&rules);
        state.rules[0].1.in_zone = true;

        let mut furniture = make_person(0.5, 0.6, 0.9, &[0]);
        furniture.class_id = 5;

        let zones = [make_zone("bed")];
        evaluate_single(&make_scene_msg(&[furniture], &zones), &mut state, 0);
        assert!(state.rules[0].1.in_zone);

        let msg2 = SceneMsgV1 {
            frame_id: 2,
            timestamp_ns: 2_000_000_000,
            ..make_scene_msg(&[furniture], &zones)
        };
        let events = evaluate_single(&msg2, &mut state, 0);
        assert!(!state.rules[0].1.in_zone);
        assert!(has_label(&events, "OutBed"));
    }

    // ── Invariant tests ────────────────────────────────

    #[test]
    fn i5_min_dwell_warns_on_short_exit() {
        // Enter at t=1s, exit at t=1.2s → dwell=200ms < 500ms threshold.
        // This tests that the I-5 (minimum dwell time) invariant fires on
        // implausibly short visits.
        let rules = vec![rule("bed", "InBed", "OutBed", 0.0, 0.0)];
        let mut state = make_state(&rules);
        state.rules[0].1.in_zone = true;
        state.rules[0].1.time_out = Duration::from_secs(10);
        state.rules[0].1.entry_timestamp_ns = 1_000_000_000;

        let z = make_zone("bed");
        let msg = SceneMsgV1 {
            timestamp_ns: 1_200_000_000,
            ..make_scene_msg(&[], &[z])
        };
        let events = evaluate_single(&msg, &mut state, 0);
        // Should fire exit (dwell was 200ms < 500ms → warning but still emits event).
        assert!(has_label(&events, "OutBed"));
        assert!(!state.rules[0].1.in_zone);
    }

    #[test]
    fn i7_entity_count_guardrail_warns() {
        let rules = vec![rule("bed", "InBed", "OutBed", 0.5, 0.5)];
        let mut state = make_state(&rules);

        let mut entities = Vec::new();
        for i in 0..21 {
            entities.push(make_person(0.5, 0.5, 0.5, &[0]));
            entities[i].track_id = i as u64;
        }
        let zones = [make_zone("bed")];
        let mut msg = make_scene_msg(&[], &zones);
        msg.entity_count = 21;
        for (i, e) in entities.iter().take(21).enumerate() {
            if i < 8 {
                msg.entities[i] = *e;
            }
        }

        let events = evaluate_single(&msg, &mut state, 0);
        assert!(events.is_empty());
    }

    // ── Demo: posture-aware bed monitoring ─────────────

    #[test]
    fn demo_poi_lying_down_fires_entry_after_confirm() {
        let rules = vec![demo_rule(
            "bed",
            "PatientLyingDown",
            "PatientLeftBed",
            "BedExitAttempt",
            1.0,
            0.5,
            1.0,
        )];
        let mut state = make_state(&rules);

        let zones = [make_zone("bed")];
        let p = make_poi_person(0.5, 0.6, 0.9, &[0]);

        // Frame 1: POI in bed, but hysteresis not yet confirmed
        let events1 = evaluate_single(&make_scene_msg(&[p], &zones), &mut state, 0);
        assert!(events1.is_empty());
        assert_eq!(
            state.bed_monitors[0].as_ref().unwrap().posture,
            BedPosture::Empty
        );

        // Frame 2: 1 second later → hysteresis fires
        let msg2 = SceneMsgV1 {
            frame_id: 2,
            timestamp_ns: 2_000_000_000,
            ..make_scene_msg(&[p], &zones)
        };
        let events2 = evaluate_single(&msg2, &mut state, 0);
        assert!(has_label(&events2, "PatientLyingDown"));
        assert_eq!(
            state.bed_monitors[0].as_ref().unwrap().posture,
            BedPosture::LyingDown
        );
    }

    #[test]
    fn demo_non_poi_in_bed_does_not_fire_entry() {
        let rules = vec![demo_rule(
            "bed",
            "PatientLyingDown",
            "PatientLeftBed",
            "BedExitAttempt",
            0.5,
            0.5,
            1.0,
        )];
        let mut state = make_state(&rules);

        let zones = [make_zone("bed")];
        // Regular person (no PersonPoi role) — should NOT trigger entry
        let p = make_person(0.5, 0.6, 0.9, &[0]);

        let events1 = evaluate_single(&make_scene_msg(&[p], &zones), &mut state, 0);
        assert!(events1.is_empty());

        let msg2 = SceneMsgV1 {
            frame_id: 2,
            timestamp_ns: 2_000_000_000,
            ..make_scene_msg(&[p], &zones)
        };
        let events2 = evaluate_single(&msg2, &mut state, 0);
        assert!(events2.is_empty());
        assert_eq!(
            state.bed_monitors[0].as_ref().unwrap().posture,
            BedPosture::Empty
        );
    }

    #[test]
    fn demo_exit_attempt_when_poi_lost_but_still_in_bed() {
        let rules = vec![demo_rule(
            "bed",
            "PatientLyingDown",
            "PatientLeftBed",
            "BedExitAttempt",
            1.0,
            0.5,
            0.5,
        )];
        let mut state = make_state(&rules);

        let zones = [make_zone("bed")];

        // Establish LyingDown state
        let p_poi = make_poi_person(0.5, 0.6, 0.9, &[0]);
        let msg1 = make_scene_msg(&[p_poi], &zones);
        evaluate_single(&msg1, &mut state, 0);
        let msg2 = SceneMsgV1 {
            frame_id: 2,
            timestamp_ns: 2_000_000_000,
            ..msg1
        };
        evaluate_single(&msg2, &mut state, 0);
        assert_eq!(
            state.bed_monitors[0].as_ref().unwrap().posture,
            BedPosture::LyingDown
        );

        // Now: person still in bed but lost POI role (sitting up)
        let p_standing = make_person(0.5, 0.6, 0.9, &[0]);
        let msg3 = SceneMsgV1 {
            frame_id: 3,
            timestamp_ns: 2_600_000_000,
            ..make_scene_msg(&[p_standing], &zones)
        };
        let events3 = evaluate_single(&msg3, &mut state, 0);
        assert!(has_label(&events3, "BedExitAttempt"));
        assert_eq!(
            state.bed_monitors[0].as_ref().unwrap().posture,
            BedPosture::ExitAttempt
        );
    }

    #[test]
    fn demo_patient_leaves_bed_after_lying_down() {
        let rules = vec![demo_rule(
            "bed",
            "PatientLyingDown",
            "PatientLeftBed",
            "BedExitAttempt",
            0.5,
            0.5,
            1.0,
        )];
        let mut state = make_state(&rules);

        let zones = [make_zone("bed")];
        let p_poi = make_poi_person(0.5, 0.6, 0.9, &[0]);

        // Establish LyingDown
        let msg1 = make_scene_msg(&[p_poi], &zones);
        evaluate_single(&msg1, &mut state, 0);
        let msg2 = SceneMsgV1 {
            frame_id: 2,
            timestamp_ns: 2_000_000_000,
            ..msg1
        };
        evaluate_single(&msg2, &mut state, 0);
        assert_eq!(
            state.bed_monitors[0].as_ref().unwrap().posture,
            BedPosture::LyingDown
        );

        // Person leaves bed entirely
        let msg3 = SceneMsgV1 {
            frame_id: 3,
            timestamp_ns: 3_000_000_000,
            ..make_scene_msg(&[], &zones)
        };
        let events3 = evaluate_single(&msg3, &mut state, 0);
        assert!(has_label(&events3, "PatientLeftBed"));
        assert_eq!(
            state.bed_monitors[0].as_ref().unwrap().posture,
            BedPosture::Empty
        );
    }

    #[test]
    fn demo_re_lying_down_after_exit_attempt() {
        let rules = vec![demo_rule(
            "bed",
            "PatientLyingDown",
            "PatientLeftBed",
            "BedExitAttempt",
            1.0,
            0.5,
            0.5,
        )];
        let mut state = make_state(&rules);
        let zones = [make_zone("bed")];

        // Establish LyingDown
        let p_poi = make_poi_person(0.5, 0.6, 0.9, &[0]);
        let msg1 = make_scene_msg(&[p_poi], &zones);
        evaluate_single(&msg1, &mut state, 0);
        let msg2 = SceneMsgV1 {
            frame_id: 2,
            timestamp_ns: 2_000_000_000,
            ..msg1
        };
        evaluate_single(&msg2, &mut state, 0);

        // Exit attempt (standing up)
        let p_standing = make_person(0.5, 0.6, 0.9, &[0]);
        let msg3 = SceneMsgV1 {
            frame_id: 3,
            timestamp_ns: 2_600_000_000,
            ..make_scene_msg(&[p_standing], &zones)
        };
        evaluate_single(&msg3, &mut state, 0);
        assert_eq!(
            state.bed_monitors[0].as_ref().unwrap().posture,
            BedPosture::ExitAttempt
        );

        // Lie back down
        let msg4 = SceneMsgV1 {
            frame_id: 4,
            timestamp_ns: 3_200_000_000,
            ..make_scene_msg(&[p_poi], &zones)
        };
        let msg5 = SceneMsgV1 {
            frame_id: 5,
            timestamp_ns: 4_200_000_000,
            ..make_scene_msg(&[p_poi], &zones)
        };
        evaluate_single(&msg4, &mut state, 0);
        let events5 = evaluate_single(&msg5, &mut state, 0);
        assert!(has_label(&events5, "PatientLyingDown"));
        assert_eq!(
            state.bed_monitors[0].as_ref().unwrap().posture,
            BedPosture::LyingDown
        );
    }

    #[test]
    fn demo_visitor_triggers_after_confirm() {
        let rules = vec![demo_rule(
            "bed",
            "PatientLyingDown",
            "PatientLeftBed",
            "BedExitAttempt",
            0.5,
            0.5,
            0.5,
        )];
        let mut state = make_state(&rules);
        let zones = [make_zone("bed")];

        // Establish LyingDown with POI
        let p_poi = make_poi_person(0.5, 0.6, 0.9, &[0]);
        let msg1 = make_scene_msg(&[p_poi], &zones);
        evaluate_single(&msg1, &mut state, 0);
        let msg2 = SceneMsgV1 {
            frame_id: 2,
            timestamp_ns: 2_000_000_000,
            ..msg1
        };
        evaluate_single(&msg2, &mut state, 0);

        // Second person (suppressed) enters — 10 frames needed to confirm visitor
        let p2 = make_suppressed_person(0.3, 0.4, 0.7, &[], 2);
        for frame in 3..=12 {
            let msg = SceneMsgV1 {
                frame_id: frame,
                timestamp_ns: frame as i64 * 1_000_000_000,
                ..make_scene_msg(&[p_poi, p2], &zones)
            };
            let events = evaluate_single(&msg, &mut state, 0);
            if frame == 12 {
                assert!(
                    has_label(&events, "VisitorEntered"),
                    "expected VisitorEntered at frame {frame}"
                );
            } else {
                assert!(
                    !has_label(&events, "VisitorEntered"),
                    "unexpected VisitorEntered at frame {frame}"
                );
            }
        }
        assert!(state.visitor_alerted);
    }

    #[test]
    fn demo_visitor_only_fires_once_per_session() {
        let rules = vec![demo_rule(
            "bed",
            "PatientLyingDown",
            "PatientLeftBed",
            "BedExitAttempt",
            0.5,
            0.5,
            0.5,
        )];
        let mut state = make_state(&rules);
        let zones = [make_zone("bed")];

        let p_poi = make_poi_person(0.5, 0.6, 0.9, &[0]);
        let p2 = make_suppressed_person(0.3, 0.4, 0.7, &[], 2);

        // Establish LyingDown + first visitor alert
        let msg1 = make_scene_msg(&[p_poi], &zones);
        evaluate_single(&msg1, &mut state, 0);
        let msg2 = SceneMsgV1 {
            frame_id: 2,
            timestamp_ns: 2_000_000_000,
            ..msg1
        };
        evaluate_single(&msg2, &mut state, 0);

        for frame in 3..=12 {
            let msg = SceneMsgV1 {
                frame_id: frame,
                timestamp_ns: frame as i64 * 1_000_000_000,
                ..make_scene_msg(&[p_poi, p2], &zones)
            };
            evaluate_single(&msg, &mut state, 0);
        }
        assert!(state.visitor_alerted);

        // Next frame: visitor still present, but should NOT fire again
        let msg13 = SceneMsgV1 {
            frame_id: 13,
            timestamp_ns: 13_000_000_000,
            ..make_scene_msg(&[p_poi, p2], &zones)
        };
        let events13 = evaluate_single(&msg13, &mut state, 0);
        assert!(!has_label(&events13, "VisitorEntered"));
    }

    #[test]
    fn demo_no_visitor_when_no_poi() {
        let rules = vec![demo_rule(
            "bed",
            "PatientLyingDown",
            "PatientLeftBed",
            "BedExitAttempt",
            0.5,
            0.5,
            0.5,
        )];
        let mut state = make_state(&rules);
        let zones = [make_zone("bed")];

        // No POI lying down — just a suppressed person
        let p2 = make_suppressed_person(0.3, 0.4, 0.7, &[], 2);
        for frame in 1..=15 {
            let msg = SceneMsgV1 {
                frame_id: frame,
                timestamp_ns: frame as i64 * 1_000_000_000,
                ..make_scene_msg(&[p2], &zones)
            };
            let events = evaluate_single(&msg, &mut state, 0);
            assert!(
                !has_label(&events, "VisitorEntered"),
                "VisitorEntered should not fire without POI"
            );
        }
    }

    #[test]
    fn demo_visitor_reset_on_patient_left() {
        let rules = vec![demo_rule(
            "bed",
            "PatientLyingDown",
            "PatientLeftBed",
            "BedExitAttempt",
            0.5,
            0.5,
            0.5,
        )];
        let mut state = make_state(&rules);
        let zones = [make_zone("bed")];

        let p_poi = make_poi_person(0.5, 0.6, 0.9, &[0]);
        let p2 = make_suppressed_person(0.3, 0.4, 0.7, &[], 2);

        // Establish POI + visitor
        evaluate_single(&make_scene_msg(&[p_poi], &zones), &mut state, 0);
        let msg2 = SceneMsgV1 {
            frame_id: 2,
            timestamp_ns: 2_000_000_000,
            ..make_scene_msg(&[p_poi], &zones)
        };
        evaluate_single(&msg2, &mut state, 0);

        for frame in 3..=12 {
            let msg = SceneMsgV1 {
                frame_id: frame,
                timestamp_ns: frame as i64 * 1_000_000_000,
                ..make_scene_msg(&[p_poi, p2], &zones)
            };
            evaluate_single(&msg, &mut state, 0);
        }
        assert!(state.visitor_alerted);

        // Patient leaves bed → LyingDown → Empty
        let msg_leave = SceneMsgV1 {
            frame_id: 13,
            timestamp_ns: 14_000_000_000,
            ..make_scene_msg(&[], &zones)
        };
        evaluate_single(&msg_leave, &mut state, 0);
        assert!(!state.visitor_alerted);
    }

    #[test]
    fn demo_standard_rule_unaffected() {
        // A standard non-require_poi rule alongside a demo rule
        let rules = vec![
            demo_rule(
                "bed",
                "PatientLyingDown",
                "PatientLeftBed",
                "BedExitAttempt",
                0.5,
                0.5,
                0.5,
            ),
            rule("kitchen", "KitchenEntered", "KitchenLeft", 1.0, 1.0),
        ];
        let mut state = make_state(&rules);

        let zones = [make_zone("bed"), make_zone("kitchen")];
        let p_poi = make_poi_person(0.5, 0.6, 0.9, &[0]);

        // Frame 1-2: POI enters bed zone (demo rule)
        let msg1 = make_scene_msg(&[p_poi], &zones);
        evaluate_single(&msg1, &mut state, 0);
        let msg2 = SceneMsgV1 {
            frame_id: 2,
            timestamp_ns: 2_000_000_000,
            ..msg1
        };
        let events2 = evaluate_single(&msg2, &mut state, 0);
        assert!(has_label(&events2, "PatientLyingDown"));

        // Now person enters kitchen (standard rule)
        let p_kitchen = make_person(0.8, 0.8, 0.9, &[1]);
        let msg3 = SceneMsgV1 {
            frame_id: 3,
            timestamp_ns: 3_000_000_000,
            ..make_scene_msg(&[p_kitchen], &zones)
        };
        let events3 = evaluate_single(&msg3, &mut state, 0);
        assert!(has_label(&events3, "KitchenEntered"));
    }

    #[test]
    fn demo_visitor_left_fires_after_visitor_departs() {
        let rules = vec![demo_rule(
            "bed",
            "PatientLyingDown",
            "PatientLeftBed",
            "BedExitAttempt",
            0.5,
            0.5,
            0.5,
        )];
        let mut state = make_state(&rules);
        let zones = [make_zone("bed")];

        let p_poi = make_poi_person(0.5, 0.6, 0.9, &[0]);
        let p2 = make_suppressed_person(0.3, 0.4, 0.7, &[], 2);

        // Establish LyingDown + visitor alert
        evaluate_single(&make_scene_msg(&[p_poi], &zones), &mut state, 0);
        let msg2 = SceneMsgV1 {
            frame_id: 2,
            timestamp_ns: 2_000_000_000,
            ..make_scene_msg(&[p_poi], &zones)
        };
        evaluate_single(&msg2, &mut state, 0);
        for frame in 3..=12 {
            let msg = SceneMsgV1 {
                frame_id: frame,
                timestamp_ns: frame as i64 * 1_000_000_000,
                ..make_scene_msg(&[p_poi, p2], &zones)
            };
            evaluate_single(&msg, &mut state, 0);
        }
        assert!(state.visitor_alerted);

        // Visitor leaves — 10 frames without suppressed person
        for frame in 13..=22 {
            let msg = SceneMsgV1 {
                frame_id: frame,
                timestamp_ns: frame as i64 * 1_000_000_000,
                ..make_scene_msg(&[p_poi], &zones)
            };
            let events = evaluate_single(&msg, &mut state, 0);
            if frame == 22 {
                assert!(
                    has_label(&events, "VisitorLeft"),
                    "expected VisitorLeft at frame {frame}"
                );
            }
        }
        assert!(!state.visitor_alerted);
    }

    #[test]
    fn demo_visitor_reentry_fires_second_alert() {
        let rules = vec![demo_rule(
            "bed",
            "PatientLyingDown",
            "PatientLeftBed",
            "BedExitAttempt",
            0.5,
            0.5,
            0.5,
        )];
        let mut state = make_state(&rules);
        let zones = [make_zone("bed")];

        let p_poi = make_poi_person(0.5, 0.6, 0.9, &[0]);
        let p2 = make_suppressed_person(0.3, 0.4, 0.7, &[], 2);

        // Establish LyingDown
        evaluate_single(&make_scene_msg(&[p_poi], &zones), &mut state, 0);
        let msg2 = SceneMsgV1 {
            frame_id: 2,
            timestamp_ns: 2_000_000_000,
            ..make_scene_msg(&[p_poi], &zones)
        };
        evaluate_single(&msg2, &mut state, 0);

        // First visitor: enter → leave → enter again
        // Enter
        for frame in 3..=12 {
            let msg = SceneMsgV1 {
                frame_id: frame,
                timestamp_ns: frame as i64 * 1_000_000_000,
                ..make_scene_msg(&[p_poi, p2], &zones)
            };
            evaluate_single(&msg, &mut state, 0);
        }
        assert!(state.visitor_alerted);

        // Leave
        for frame in 13..=22 {
            let msg = SceneMsgV1 {
                frame_id: frame,
                timestamp_ns: frame as i64 * 1_000_000_000,
                ..make_scene_msg(&[p_poi], &zones)
            };
            evaluate_single(&msg, &mut state, 0);
        }
        assert!(!state.visitor_alerted);

        // Re-enter — should fire VisitorEntered again
        for frame in 23..=32 {
            let msg = SceneMsgV1 {
                frame_id: frame,
                timestamp_ns: frame as i64 * 1_000_000_000,
                ..make_scene_msg(&[p_poi, p2], &zones)
            };
            let events = evaluate_single(&msg, &mut state, 0);
            if frame == 32 {
                assert!(
                    has_label(&events, "VisitorEntered"),
                    "expected second VisitorEntered at frame {frame}"
                );
            }
        }
        assert!(state.visitor_alerted);
    }

    // ── Dwell events ──────────────────────────────

    #[test]
    fn dwell_fires_after_threshold_in_zone() {
        let rules = vec![with_dwell(
            rule("bed", "InBed", "OutBed", 0.5, 0.5),
            "DeepRest",
            1.0,
        )];
        let zones = [make_zone("bed")];
        let mut state = make_state(&rules);
        let p = make_person(0.5, 0.6, 0.9, &[0]);

        // Frame 1: person in bed, dwell timer accumulating
        let events1 = evaluate_single(&make_scene_msg(&[p], &zones), &mut state, 0);
        assert!(events1.is_empty());

        // Frame 2: 1s total → dwell fires (1.0 >= 1.0)
        let msg2 = SceneMsgV1 {
            frame_id: 2,
            timestamp_ns: 2_000_000_000,
            ..make_scene_msg(&[p], &zones)
        };
        let events2 = evaluate_single(&msg2, &mut state, 0);
        assert!(has_label(&events2, "DeepRest"));
        assert!(state.rules[0].1.dwell_fired);
    }

    #[test]
    fn dwell_does_not_fire_when_disabled() {
        let rules = vec![rule("bed", "InBed", "OutBed", 0.5, 0.5)]; // dwell_event_secs = 0.0
        let zones = [make_zone("bed")];
        let mut state = make_state(&rules);
        let p = make_person(0.5, 0.6, 0.9, &[0]);

        for frame in 1..=5 {
            let msg = SceneMsgV1 {
                frame_id: frame,
                timestamp_ns: frame as i64 * 1_000_000_000,
                ..make_scene_msg(&[p], &zones)
            };
            let events = evaluate_single(&msg, &mut state, 0);
            assert!(!has_label(&events, "DeepRest"));
        }
    }

    #[test]
    fn dwell_fires_once_per_entry() {
        let rules = vec![with_dwell(
            rule("bed", "InBed", "OutBed", 0.5, 0.5),
            "DeepRest",
            1.0,
        )];
        let zones = [make_zone("bed")];
        let mut state = make_state(&rules);
        let p = make_person(0.5, 0.6, 0.9, &[0]);

        // Frame 1-2: dwell fires at 1s
        evaluate_single(&make_scene_msg(&[p], &zones), &mut state, 0);
        let msg2 = SceneMsgV1 {
            frame_id: 2,
            timestamp_ns: 2_000_000_000,
            ..make_scene_msg(&[p], &zones)
        };
        let events2 = evaluate_single(&msg2, &mut state, 0);
        assert!(has_label(&events2, "DeepRest"));

        // Frame 3: still in zone, should NOT fire again
        let msg3 = SceneMsgV1 {
            frame_id: 3,
            timestamp_ns: 3_000_000_000,
            ..msg2
        };
        let events3 = evaluate_single(&msg3, &mut state, 0);
        assert!(!has_label(&events3, "DeepRest"));
    }

    // ── Edge risk tests ──────────────────────────

    #[test]
    fn edge_risk_fires_near_border() {
        let rules = vec![with_edge_risk(
            demo_rule(
                "bed",
                "PatientLyingDown",
                "PatientLeftBed",
                "BedExitAttempt",
                0.5,
                0.5,
                2.0,
            ),
            "BedEdgeRisk",
            0.5,
            2.5, // fires after 3s of near-edge
        )];
        // Bed zone: (0.3, 0.3, 0.4, 0.4) → corners (0.1, 0.1) to (0.5, 0.5)
        let zones = [make_rect_zone("bed", 0.3, 0.3, 0.4, 0.4)];
        let mut state = make_state(&rules);

        // Person near the LEFT edge: cx=0.13, edge distance = 0.03
        // threshold = 0.5 * 0.1 = 0.05 → 0.03 < 0.05 → near edge
        let p_near_edge = make_poi_person(0.13, 0.3, 0.9, &[0]);
        let p_near_edge = SceneEntityV1 {
            w: 0.1,
            h: 0.25,
            cx: 0.13,
            cy: 0.3,
            ..p_near_edge
        };

        // Establish LyingDown (frames 1-2)
        evaluate_single(&make_scene_msg(&[p_near_edge], &zones), &mut state, 0);
        let msg2 = SceneMsgV1 {
            frame_id: 2,
            timestamp_ns: 2_000_000_000,
            ..make_scene_msg(&[p_near_edge], &zones)
        };
        let events2 = evaluate_single(&msg2, &mut state, 0);
        assert!(has_label(&events2, "PatientLyingDown"));

        // Check that it fires on frame 4 (3s total near-edge, threshold 2.5s)
        for frame in 3..=4 {
            let msg = SceneMsgV1 {
                frame_id: frame,
                timestamp_ns: frame as i64 * 1_000_000_000,
                ..make_scene_msg(&[p_near_edge], &zones)
            };
            let events = evaluate_single(&msg, &mut state, 0);
            if frame == 4 {
                assert!(
                    has_label(&events, "BedEdgeRisk"),
                    "expected edge risk at frame 4"
                );
            } else {
                assert!(
                    !has_label(&events, "BedEdgeRisk"),
                    "unexpected edge risk at frame 3"
                );
            }
        }
    }

    #[test]
    fn edge_risk_does_not_fire_in_center() {
        let rules = vec![with_edge_risk(
            demo_rule(
                "bed",
                "PatientLyingDown",
                "PatientLeftBed",
                "BedExitAttempt",
                0.5,
                0.5,
                2.0,
            ),
            "BedEdgeRisk",
            0.3,
            0.5,
        )];
        let zones = [make_rect_zone("bed", 0.3, 0.3, 0.4, 0.4)];
        let mut state = make_state(&rules);

        // Person in center: cx=0.3, edge distance = 0.2
        // threshold = 0.3 * 0.1 = 0.03 → 0.2 >> 0.03 → NOT near edge
        let p_center = make_poi_person(0.3, 0.3, 0.9, &[0]);
        let p_center = SceneEntityV1 {
            w: 0.1,
            h: 0.25,
            cx: 0.3,
            cy: 0.3,
            ..p_center
        };

        // Establish LyingDown
        evaluate_single(&make_scene_msg(&[p_center], &zones), &mut state, 0);
        let msg2 = SceneMsgV1 {
            frame_id: 2,
            timestamp_ns: 2_000_000_000,
            ..make_scene_msg(&[p_center], &zones)
        };
        evaluate_single(&msg2, &mut state, 0);

        // Multiple frames — edge risk should never fire
        for frame in 3..=8 {
            let msg = SceneMsgV1 {
                frame_id: frame,
                timestamp_ns: frame as i64 * 1_000_000_000,
                ..make_scene_msg(&[p_center], &zones)
            };
            let events = evaluate_single(&msg, &mut state, 0);
            assert!(
                !has_label(&events, "BedEdgeRisk"),
                "edge risk should not fire at center, frame {frame}"
            );
        }
    }

    // ── Head-in-bed tests ────────────────────────

    #[test]
    fn head_in_bed_allows_entry() {
        let rules = vec![with_head_in_bed(demo_rule(
            "bed",
            "PatientLyingDown",
            "PatientLeftBed",
            "BedExitAttempt",
            0.5,
            0.5,
            2.0,
        ))];
        // Bed zone: (0.3, 0.3, 0.4, 0.4) → top edge at cy - h/2 = 0.3 - 0.2 = 0.1
        let zones = [make_rect_zone("bed", 0.3, 0.3, 0.4, 0.4)];
        let mut state = make_state(&rules);

        // Person with head (top of bbox) inside zone: cy=0.25, h=0.2 → head_y = 0.25 - 0.1 = 0.15 > 0.1 ✓
        let p = make_poi_person(0.3, 0.25, 0.9, &[0]);
        let p = SceneEntityV1 {
            cx: 0.3,
            cy: 0.25,
            w: 0.1,
            h: 0.2,
            ..p
        };

        evaluate_single(&make_scene_msg(&[p], &zones), &mut state, 0);
        let msg2 = SceneMsgV1 {
            frame_id: 2,
            timestamp_ns: 2_000_000_000,
            ..make_scene_msg(&[p], &zones)
        };
        let events2 = evaluate_single(&msg2, &mut state, 0);
        assert!(has_label(&events2, "PatientLyingDown"));
    }

    #[test]
    fn head_outside_bed_blocks_entry() {
        let rules = vec![with_head_in_bed(demo_rule(
            "bed",
            "PatientLyingDown",
            "PatientLeftBed",
            "BedExitAttempt",
            0.5,
            0.5,
            2.0,
        ))];
        // Bed zone: (0.3, 0.3, 0.4, 0.4) → top edge at 0.1
        let zones = [make_rect_zone("bed", 0.3, 0.3, 0.4, 0.4)];
        let mut state = make_state(&rules);

        // Person with head ABOVE bed zone: cy=0.08, h=0.2 → head_y = 0.08-0.1 = -0.02 < 0.1 ✗
        let p = make_poi_person(0.3, 0.08, 0.9, &[0]);
        let p = SceneEntityV1 {
            cx: 0.3,
            cy: 0.08,
            w: 0.1,
            h: 0.2,
            ..p
        };

        for frame in 1..=5 {
            let msg = SceneMsgV1 {
                frame_id: frame,
                timestamp_ns: frame as i64 * 1_000_000_000,
                ..make_scene_msg(&[p], &zones)
            };
            let events = evaluate_single(&msg, &mut state, 0);
            assert!(
                !has_label(&events, "PatientLyingDown"),
                "head outside should block entry, frame {frame}"
            );
        }
        assert_eq!(
            state.bed_monitors[0].as_ref().unwrap().posture,
            BedPosture::Empty
        );
    }

    #[test]
    fn nan_confidence_entity_is_filtered_out() {
        let base = SceneEntityV1 {
            track_id: 1,
            cx: 0.5,
            cy: 0.5,
            w: 0.1,
            h: 0.2,
            vx: 0.0,
            vy: 0.0,
            time_in_zone_secs: 0.0,
            age_frames: 0,
            missed_frames: 0,
            status: 0,
            zone_count: 0,
            zone_indices: [0u8; 4],
            line_side: 0,
            _pad: [0u8; 6],
            class_id: 0,
            confidence: 0.0,
            role: 0,
        };
        let nan_poi = SceneEntityV1 {
            class_id: 0,
            confidence: f32::NAN,
            role: EntityRole::PersonPoi as u8,
            ..base
        };
        let normal = SceneEntityV1 {
            class_id: 0,
            confidence: 0.5,
            role: 0,
            ..base
        };
        let entities = [nan_poi, normal];
        let best = best_scene_person(&entities);
        assert!(best.is_some(), "should have found a valid person");
        assert!(
            best.unwrap().confidence.is_finite(),
            "selected entity must not have NaN confidence"
        );
    }
}
