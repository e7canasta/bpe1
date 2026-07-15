//! **Story 02**: Person leaves and scene clears after debounce.
//!
//! ```gherkin
//!   Scenario: Person leaves the monitored scene
//!     Given the scene is Occupied with a person present
//!     And the leave debounce is 600ms (3 empty ticks)
//!     When the scene is empty for 3 consecutive ticks
//!     Then the system transitions Occupied → Clear
//!     And an Alert event is emitted with code "scene_clear"
//! ```

use super::runner::ScenarioRunner;
use super::types::Scenario;

#[test]
fn story_02_person_leaves_scene_clears() {
    let scenario = Scenario::new("person_leaves_scene_clears", 200, 400, 600, 5)
        .step(0, vec![(100, 100, 50, 80)]) // T=0ms:    1 person
        .step(200, vec![(110, 90, 50, 80)]) // T=200ms:  still here (accumulates enter)
        .step(400, vec![(115, 95, 50, 80)]) // T=400ms:  enter_timer fires → Occupied
        .step(600, vec![]) // T=600ms:  person left
        .step(800, vec![]) // T=800ms:  still empty
        .step(1000, vec![]) // T=1000ms: still empty (600ms empty → leave fires)
        .step(1200, vec![]); // T=1200ms: stay Clear

    let trace = ScenarioRunner::run(&scenario);

    // Expected: Clear, Clear, Occupied, Occupied, Occupied, Occupied, Clear
    //                                          ↑ enter fires   ↑ leave fires at 600ms accum
    assert_eq!(
        trace.state_sequence(),
        vec!["Clear", "Clear", "Occupied", "Occupied", "Occupied", "Clear", "Clear"],
        "expected enter at tick 3, leave at tick 6"
    );

    // Transition to Occupied at tick 3
    assert!(
        trace.has_event_containing(3, "StateChange:presence:Clear->Occupied"),
        "tick 3 should transition to Occupied"
    );
    assert!(
        trace.has_event_containing(3, "Alert:info:person_detected"),
        "tick 3 should have person_detected alert"
    );

    // Transition to Clear at tick 6 (3 empty ticks = 600ms)
    assert!(
        trace.has_event_containing(6, "StateChange:presence:Occupied->Clear"),
        "tick 6 should transition Occupied->Clear, got events: {:?}",
        trace.events_at(6)
    );
    assert!(
        trace.has_event_containing(6, "Alert:info:scene_clear"),
        "tick 6 should have scene_clear alert"
    );
}
