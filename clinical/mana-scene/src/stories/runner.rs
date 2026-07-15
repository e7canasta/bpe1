//! Scenario runner — executes a `Scenario` through `SceneEngine::scan()`.
//!
//! This is the simulation harness. It builds a `PresenceFsm` from the
//! scenario parameters, feeds each `TickStep` as a `TickInput`, and
//! collects the resulting `SimulationTrace`.

use mana_brain_engine::{scene_engine::TickInput, FsmTree, SceneEngine, SceneState};
use mana_fsm::events::SceneEvent;
use mana_fsm::fsm::FsmId;
use mana_fsm::guard::PerceptionKey;
use mana_fsm::types::BBox;
use std::time::Duration;

use super::presence_fsm::PresenceFsm;
use super::types::{Scenario, SimulationTrace, TickObservation};

const STREAM_ID: &str = "test_cam";
const MODEL_ID: &str = "person_model";

/// Builds a BBox from (x, y, w, h) with confidence 0.95.
fn bbox((x, y, w, h): (u32, u32, u32, u32)) -> BBox {
    BBox {
        x,
        y,
        w,
        h,
        conf: 0.95,
    }
}

/// Convert an event to a human-readable string for assertion output.
fn event_label(evt: &SceneEvent) -> String {
    match evt {
        SceneEvent::StateChange { fsm, from, to } => {
            format!("StateChange:{fsm}:{from}->{to}")
        }
        SceneEvent::Alert { code, severity, .. } => {
            format!("Alert:{severity}:{code}")
        }
        _ => String::from("?"),
    }
}

/// Runner that executes a scenario and records every tick's state.
pub struct ScenarioRunner {
    // Nothing to hold — run() is a pure function.
}

impl ScenarioRunner {
    /// Execute the scenario and return a complete simulation trace.
    pub fn run(scenario: &Scenario) -> SimulationTrace {
        let fsm = PresenceFsm::new(
            FsmId(0),
            scenario.guard_interval_ms,
            scenario.enter_debounce(),
            scenario.leave_debounce(),
            scenario.crowded_threshold,
            STREAM_ID,
            MODEL_ID,
        );

        let mut tree = FsmTree::<SceneState>::new();
        tree.set_root(Box::new(fsm));
        let mut engine = SceneEngine::new(tree);

        let detection_key = PerceptionKey {
            stream_id: STREAM_ID.into(),
            model_id: MODEL_ID.into(),
            roi_id: String::new(),
        };

        let mut observations: Vec<TickObservation> = Vec::with_capacity(scenario.steps.len());
        let mut current_state: String = String::from("Clear");

        for step in &scenario.steps {
            // Build PersonPerception from step's bboxes (empty = no persons)
            let persons: Vec<mana_fsm::perception::Person> = step
                .person_bboxes
                .iter()
                .map(|&(x, y, w, h)| mana_fsm::perception::Person {
                    bbox: bbox((x, y, w, h)),
                    confidence: 0.95,
                    keypoints: vec![],
                    mask: None,
                })
                .collect();
            let pp = mana_fsm::perception::PersonPerception {
                persons,
                duration_ms: 0.0,
            };

            let input = TickInput::builder(Duration::from_millis(step.time_ms))
                .with_person(detection_key.clone(), pp)
                .build();

            let output = engine.scan(input);

            // Derive state from StateChange events (last "to" wins)
            let events: Vec<String> = output.events.iter().map(event_label).collect();
            for evt in &output.events {
                if let SceneEvent::StateChange { to, .. } = evt {
                    current_state = to.clone();
                }
            }

            observations.push(TickObservation {
                tick: engine.tick_count(),
                time_ms: step.time_ms,
                state: current_state.clone(),
                events,
            });
        }

        SimulationTrace {
            scenario_name: scenario.name,
            observations,
        }
    }
}
