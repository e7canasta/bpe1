//! **Story 03**: Brief person flicker does NOT trigger a false clear.
//!
//! ```gherkin
//!   Scenario: Person leaves briefly and returns (detection flicker)
//!     Given the scene is Occupied
//!     When a person disappears for 1 tick and reappears
//!     Then the system remains Occupied
//!     And no Occupied→Clear transition is emitted
//! ```

use super::runner::ScenarioRunner;
use super::types::Scenario;

#[test]
fn story_03_flicker_no_false_clear() {
    let scenario = Scenario::new("flicker_no_false_clear", 200, 400, 600, 5)
        .step(0, vec![(100, 100, 50, 80)]) // T=0ms:    1 person
        .step(200, vec![(110, 90, 50, 80)]) // T=200ms:  still here
        .step(400, vec![(115, 95, 50, 80)]) // T=400ms:  → Occupied
        // Person flickers out for 1 tick
        .step(600, vec![]) // T=600ms:  gone (leave_timer = 200ms)
        // Person returns immediately
        .step(800, vec![(120, 100, 50, 80)]) // T=800ms:  back (leave_timer resets!)
        // Stay
        .step(1000, vec![(110, 90, 50, 80)]) // T=1000ms: still here
        .step(1200, vec![(115, 95, 50, 80)]); // T=1200ms: still here

    let trace = ScenarioRunner::run(&scenario);

    // State should reach Occupied at tick 3 and NEVER go back to Clear
    assert_eq!(
        trace.state_sequence(),
        vec!["Clear", "Clear", "Occupied", "Occupied", "Occupied", "Occupied", "Occupied"],
        "flicker must not cause Occupied→Clear transition"
    );

    // No Clear transition anywhere after tick 3
    for obs in &trace.observations {
        if obs.tick > 3 {
            assert!(
                !obs.events.iter().any(|e| e.contains("->Clear")),
                "tick {} should not have ->Clear event: {:?}",
                obs.tick,
                obs.events
            );
        }
    }
}
