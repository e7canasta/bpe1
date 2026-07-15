//! **Story 04**: Crowded scene triggers elevated alert.
//!
//! ```gherkin
//!   Scenario: Multiple persons enter the scene
//!     Given the scene is Clear
//!     And the crowded threshold is 3 persons
//!     When 4 persons are detected simultaneously for 2 consecutive ticks
//!     Then the system transitions Clear → Crowded
//!     And an Alert is emitted with code "crowded_detected"
//! ```

use super::runner::ScenarioRunner;
use super::types::Scenario;

#[test]
fn story_04_crowded_scene_alert() {
    let four_persons = vec![
        (100, 100, 40, 70),
        (200, 100, 40, 70),
        (300, 100, 40, 70),
        (400, 100, 40, 70),
    ];

    let scenario = Scenario::new("crowded_scene_alert", 200, 400, 600, 3)
        .step(0, four_persons.clone()) // T=0ms:    4 persons
        .step(200, four_persons.clone()) // T=200ms:  still 4
        .step(400, four_persons.clone()) // T=400ms:  → Occupied? No, should be Crowded
        .step(600, four_persons.clone()); // T=600ms:  stay Crowded

    let trace = ScenarioRunner::run(&scenario);

    // With 4 persons (≥3), should skip Occupied and go straight to Crowded
    let seq = trace.state_sequence();
    assert!(
        seq.contains(&"Crowded"),
        "expected Crowded state in sequence: {:?}",
        seq
    );

    // Transition happens at tick 3 (400ms accum >= 400ms enter timeout)
    assert!(
        trace.has_event_containing(3, "StateChange:presence:Clear->Crowded"),
        "tick 3 should transition Clear->Crowded, got events: {:?}",
        trace.events_at(3)
    );
    assert!(
        trace.has_event_containing(3, "Alert:info:crowded_detected"),
        "tick 3 should have crowded_detected alert"
    );

    // Should NOT have an Occupied transition (direct to Crowded)
    for obs in &trace.observations {
        assert!(
            !obs.events.iter().any(|e| e.contains("->Occupied")),
            "should skip Occupied when crowded on entry, but tick {} has: {:?}",
            obs.tick,
            obs.events
        );
    }
}
