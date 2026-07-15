//! TOML-driven scenario tests — one test per `.toml` fixture.
//!
//! Each test loads its `.toml` via `include_str!()`, parses into a
//! `LoadedScenario`, runs the `ScenarioRunner`, and auto-asserts every
//! `[[expect]]` block against the `SimulationTrace`.

use super::runner::ScenarioRunner;
use super::toml_loader;

/// Run a TOML scenario and assert all expectations.
fn assert_toml_scenario(toml: &str) {
    let loaded = toml_loader::load_scenario(toml).unwrap();
    let trace = ScenarioRunner::run(&loaded.scenario);

    for expected in &loaded.expects {
        let actual_state = trace.state_at(expected.tick).unwrap_or("?");
        assert_eq!(
            actual_state, expected.state,
            "tick {}: expected state {:?}, got {:?}",
            expected.tick, expected.state, actual_state
        );

        for event in &expected.events {
            assert!(
                trace.has_event_containing(expected.tick, event),
                "tick {}: missing event {:?}. Events: {:?}",
                expected.tick,
                event,
                trace.events_at(expected.tick)
            );
        }
    }
}

#[test]
fn story_01_toml() {
    assert_toml_scenario(include_str!("../../tests/fixtures/story_01_enters.toml"));
}

#[test]
fn story_02_toml() {
    assert_toml_scenario(include_str!("../../tests/fixtures/story_02_leaves.toml"));
}

#[test]
fn story_03_toml() {
    assert_toml_scenario(include_str!("../../tests/fixtures/story_03_flicker.toml"));
}

#[test]
fn story_04_toml() {
    assert_toml_scenario(include_str!("../../tests/fixtures/story_04_crowded.toml"));
}
