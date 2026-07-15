//! **Story 01**: Person enters an empty monitored scene.
//!
//! ```gherkin
//! Feature: Person detection alerts
//!   As a security operator
//!   I want to be notified when a person enters the scene
//!   So that I can respond to potential intrusions
//!
//!   Scenario: Person walks into an empty room
//!     Given the scene is Clear with no persons detected
//!     And the presence guard polls every 200ms
//!     When a person is detected for 3 consecutive ticks (600ms)
//!     Then the system transitions Clear → Occupied
//!     And an Alert event is emitted with code "person_detected"
//! ```

use super::runner::ScenarioRunner;
use super::types::Scenario;

#[test]
fn story_01_person_enters_empty_scene() {
    let scenario = Scenario::new("person_enters_empty_scene", 200, 400, 600, 5)
        .step(0, vec![]) // T=0ms:    empty
        .step(200, vec![(100, 100, 50, 80)]) // T=200ms:  1 person enters
        .step(400, vec![(110, 90, 50, 80)]) // T=400ms:  still here (400ms accumulated → q=true)
        .step(600, vec![(120, 100, 50, 80)]); // T=600ms:  still here

    let trace = ScenarioRunner::run(&scenario);

    // State sequence: Clear, Clear, Occupied, Occupied
    assert_eq!(
        trace.state_sequence(),
        vec!["Clear", "Clear", "Occupied", "Occupied"],
        "expected Clear→Clear→Occupied→Occupied"
    );

    // Tick 3 is where transition happens (2 ticks of 200ms each = 400ms)
    assert!(
        trace.has_event_containing(3, "StateChange:presence:Clear->Occupied"),
        "tick 3 should have StateChange Clear->Occupied"
    );
    assert!(
        trace.has_event_containing(3, "Alert:info:person_detected"),
        "tick 3 should have Alert person_detected"
    );

    // No events on other ticks
    assert!(
        trace.events_at(1).map(|e| e.is_empty()).unwrap_or(true),
        "tick 1 should have no events"
    );
    assert!(
        trace.events_at(2).map(|e| e.is_empty()).unwrap_or(true),
        "tick 2 should have no events (accumulating enter timer)"
    );
    assert!(
        trace.events_at(4).map(|e| e.is_empty()).unwrap_or(true),
        "tick 4 should have no events (already Occupied)"
    );
}
