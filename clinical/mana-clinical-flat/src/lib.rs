//! mana-clinical-flat — the current BedMonitor state machine behind the
//! stable [`ClinicalEngine`] trait.
//!
//! This crate extracts the clinical evaluation logic (config, state, rules,
//! world_eval) from `mana-scene-clinical` and packages it as the first
//! non-trivial implementation of `ClinicalEngine` (name = "flat").
//!
//! The boundary node (`mana-scene-clinical`) selects this engine via the
//! compile-time factory when `engine = "flat"` in TOML.

#![forbid(unsafe_code)]

pub mod config;
pub mod rules;
pub mod state;
pub mod world_eval;

use mana_clinical_engine::{ClinicalEngine, ClinicalInputs, SceneFrame};
use mana_types::event::SceneEventV1;

use crate::config::RulesSection;
use crate::state::SceneState;

/// The flat clinical engine — wraps the current `BedMonitor` state machine.
///
/// Flat rules are positional: one `(ClinicalRule, ZoneTracker)` pair per
/// configured rule, plus optional `BedMonitor` for posture-aware rules.
/// Supports both single-head and multi-head (`[[rules.heads]]`) configurations.
pub struct FlatEngine {
    state: SceneState,
    source_id: u32,
}

impl FlatEngine {
    /// Create a new flat engine from the raw `[rules]` TOML value.
    ///
    /// The `rules_toml` is the deserialized `[rules]` section of the
    /// clinical TOML — the node passes it through without inspection.
    pub fn new(source_id: u32, rules_toml: &toml::Value) -> anyhow::Result<Self> {
        let rules: RulesSection = toml::from_str(&toml::to_string(rules_toml)?)?;
        rules.validate()?;
        let state = Self::build_state(&rules);
        Ok(Self { state, source_id })
    }

    fn build_state(rules: &RulesSection) -> SceneState {
        if !rules.heads.is_empty() {
            SceneState::new_heads(&rules.heads)
        } else {
            SceneState::new_single(&rules.clinical)
        }
    }
}

impl ClinicalEngine for FlatEngine {
    fn name(&self) -> &'static str {
        "flat"
    }

    fn required_inputs(&self) -> ClinicalInputs {
        ClinicalInputs {
            needs_scene: true,
            needs_entity: false,
            supports_signals: false,
        }
    }

    fn tick(&mut self, frame: &SceneFrame) -> Vec<SceneEventV1> {
        crate::rules::evaluate_all(frame.scene, &mut self.state, self.source_id)
    }

    fn reconfigure(&mut self, rules_toml: &toml::Value) -> anyhow::Result<()> {
        let rules: RulesSection = toml::from_str(&toml::to_string(rules_toml)?)?;
        rules.validate()?;
        self.state = Self::build_state(&rules);
        tracing::info!(
            heads = if !rules.heads.is_empty() {
                rules.heads.len()
            } else {
                1
            },
            "flat engine reconfigured (confirmation timers reset)"
        );
        Ok(())
    }
}

// ── Contract tests ──────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::encode_label;
    use mana_types::event::SceneEventType;
    use mana_types::scene_msg::{EntityRole, SceneEntityV1, SceneMsgV1, ZoneV1};

    fn make_zone(name: &str) -> ZoneV1 {
        let mut name_bytes = [0u8; 32];
        let b = name.as_bytes();
        name_bytes[..b.len()].copy_from_slice(b);
        ZoneV1 {
            name: name_bytes,
            ..Default::default()
        }
    }

    fn make_poi_person(cx: f32, cy: f32, conf: f32, zone_indices: &[u8]) -> SceneEntityV1 {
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
            role: EntityRole::PersonPoi as u8,
            zone_count: n as u8,
            zone_indices: indices,
            ..Default::default()
        }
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

    fn demo_rules_toml() -> toml::Value {
        toml::from_str(
            r#"
            [[clinical]]
            zone = "bed"
            on_enter = "PatientLyingDown"
            on_exit = "PatientLeftBed"
            require_poi = true
            entry_confirm_secs = 1.0
            exit_confirm_secs = 1.0
            exit_attempt_label = "BedExitAttempt"
            exit_attempt_confirm_secs = 1.0
            visitor_enter_label = "VisitorEntered"
            visitor_leave_label = "VisitorLeft"
            visitor_confirm_frames = 10
            "#,
        )
        .unwrap()
    }

    #[test]
    fn flat_engine_trait_produces_lying_down_event() {
        let rules_toml = demo_rules_toml();
        let mut engine = FlatEngine::new(42, &rules_toml).expect("engine should parse demo rules");
        assert_eq!(engine.name(), "flat");
        assert!(engine.required_inputs().needs_scene);

        let zones = [make_zone("bed")];
        let p = make_poi_person(0.5, 0.6, 0.9, &[0]);

        // Frame 1: POI in bed, hysteresis accumulating (entry_confirm_secs=1.0)
        let msg1 = make_scene_msg(&[p], &zones);
        let frame1 = SceneFrame {
            scene: &msg1,
            entities: None,
        };
        let events1 = engine.tick(&frame1);
        assert!(events1.is_empty(), "first frame should not fire entry");

        // Frame 2: 1s later → entry confirmed
        let msg2 = SceneMsgV1 {
            frame_id: 2,
            timestamp_ns: 2_000_000_000,
            ..msg1
        };
        let frame2 = SceneFrame {
            scene: &msg2,
            entities: None,
        };
        let events2 = engine.tick(&frame2);

        let expected = encode_label("PatientLyingDown");
        let found = events2.iter().any(|e| {
            e.event_type == SceneEventType::Custom && e.custom_event_label() == Some(&expected)
        });
        assert!(found, "expected PatientLyingDown event on second tick");
    }

    #[test]
    fn flat_engine_reconfigure_resets_state() {
        let rules_toml = demo_rules_toml();
        let mut engine = FlatEngine::new(0, &rules_toml).unwrap();

        let zones = [make_zone("bed")];
        let p = make_poi_person(0.5, 0.6, 0.9, &[0]);
        let msg1 = make_scene_msg(&[p], &zones);
        let frame1 = SceneFrame {
            scene: &msg1,
            entities: None,
        };
        engine.tick(&frame1);

        // Reconfigure should reset accumulation timers — entry doesn't fire on first frame
        engine
            .reconfigure(&rules_toml)
            .expect("reconfigure should succeed");
        let events = engine.tick(&frame1);
        assert!(events.is_empty(), "reconfigure should reset hysteresis");
    }
}
