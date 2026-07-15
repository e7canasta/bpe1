//! FallDetector — alert generation for fall-related FSM transitions.
//!
//! Two-phase detection:
//! - FALL_SUSPECTED: abrupt Standing → Lying/OnFloor transition
//! - FALL_DETECTED: OnFloor persisted for `fall_confirm_ticks` consecutive feeds

use super::ActivityState;
use crate::{Posture, SceneEvent};

// ── Alert codes ─────────────────────────────────────────────────

const FALL_DETECTED: &str = "FALL_DETECTED";
const FALL_SUSPECTED: &str = "FALL_SUSPECTED";

// ── Public API ───────────────────────────────────────────────────

/// Check whether an `ActivityState` represents a lying posture.
pub(crate) fn is_lying_posture(s: ActivityState) -> bool {
    matches!(
        s,
        ActivityState::Lying | ActivityState::OnFloor | ActivityState::LyingInBed
    )
}

/// Derive the `ActivityState` from posture and location classifications.
///
/// Pure function — no FSM state needed.
pub(crate) fn activity_state_from_posture_location(
    posture: Posture,
    location: crate::Location,
) -> ActivityState {
    match (posture, location) {
        (Posture::OutOfView, _) => ActivityState::OutOfView,
        (Posture::Standing, _) => ActivityState::Standing,
        (Posture::Sitting, crate::Location::SittingOnBed) => ActivityState::SittingOnBed,
        (Posture::Sitting, _) => ActivityState::Sitting,
        (Posture::Lying, crate::Location::InBed) => ActivityState::LyingInBed,
        (Posture::Lying, crate::Location::OnFloor) => ActivityState::OnFloor,
        (Posture::Lying, _) => ActivityState::Lying,
        (Posture::Crouching, _) => ActivityState::Crouching,
    }
}

/// Emit fall-detection alert events for the current tick.
///
/// Returns zero, one, or two events:
/// - `FALL_SUSPECTED` — abrupt Standing→Lying transition.
/// - `FALL_DETECTED` — triggered by the `SustainedAlert` value object when
///   OnFloor has persisted for the configured threshold.
pub(crate) fn emit_fall_events(
    prev_state: ActivityState,
    current_state: ActivityState,
    fall_fired: bool,
) -> Vec<SceneEvent> {
    let mut events = Vec::new();

    if current_state != prev_state
        && prev_state == ActivityState::Standing
        && is_lying_posture(current_state)
    {
        events.push(SceneEvent::Alert {
            severity: "warning".into(),
            code: FALL_SUSPECTED.into(),
            detail: Some(format!(
                "resident_activity abrupt transition: standing → {}",
                current_state.display()
            )),
            shadow: false,
        });
    }

    if fall_fired {
        events.push(SceneEvent::Alert {
            severity: "critical".into(),
            code: FALL_DETECTED.into(),
            detail: Some("resident on floor sustained — fall detected".into()),
            shadow: false,
        });
    }

    events
}

// ── Tests ────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SceneEvent;

    #[test]
    fn standing_to_lying_emits_fall_suspected() {
        let events = emit_fall_events(ActivityState::Standing, ActivityState::OnFloor, false);
        assert!(!events.is_empty());
        let alert = &events[0];
        assert!(matches!(alert, SceneEvent::Alert {code, ..} if code == "FALL_SUSPECTED"));
    }

    #[test]
    fn lying_to_lying_no_alert() {
        let events = emit_fall_events(ActivityState::LyingInBed, ActivityState::LyingInBed, false);
        assert!(events.is_empty());
    }

    #[test]
    fn fall_fired_emits_detected() {
        let events = emit_fall_events(ActivityState::OnFloor, ActivityState::OnFloor, true);
        let has_detected = events
            .iter()
            .any(|e| matches!(e, SceneEvent::Alert { code, .. } if code == "FALL_DETECTED"));
        assert!(has_detected);
    }

    #[test]
    fn no_fall_fired_no_detected() {
        let events = emit_fall_events(ActivityState::OnFloor, ActivityState::OnFloor, false);
        let has_detected = events
            .iter()
            .any(|e| matches!(e, SceneEvent::Alert { code, .. } if code == "FALL_DETECTED"));
        assert!(!has_detected);
    }

    #[test]
    fn sitting_is_not_lying_posture() {
        assert!(!is_lying_posture(ActivityState::Sitting));
        assert!(!is_lying_posture(ActivityState::Standing));
    }

    #[test]
    fn lying_in_bed_is_lying_posture() {
        assert!(is_lying_posture(ActivityState::LyingInBed));
        assert!(is_lying_posture(ActivityState::OnFloor));
    }
}
