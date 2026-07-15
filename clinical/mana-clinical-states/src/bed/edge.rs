//! Edge detection domain — sustained edge alert, getting-up phase tracking.
//!
//! The `GettingUpPhase` state machine tracks the progression:
//! `None → WasLying → WasSittingUp → (edge alert)`
//! This prevents false positives: a person sitting on the bed edge after
//! having been standing is not a "getting up" event.

use super::hsm::GettingUpPhase;
use super::occupancy::{BedOccupancy, GETTING_UP_ATTEMPT};
use super::BedState;
use crate::{SceneContext, SceneEvent};

/// Tick all temporal counters: HSM-level, state-local, and getting-up phase.
///
/// Each concern delegates to its owning type:
/// - `ticks_in_current_state` / `occupied_duration_ticks` — HSM base (inlined)
/// - `SleepingData::tick()` — stillness counter (accessed through enum)
/// - `RestlessData::tick(bbox)` — displacement peak tracking (accessed through enum)
/// - `GettingUpPhase::advance()` — getting-up progression
pub(crate) fn update_timers(
    bed: &mut BedState,
    new_state: &BedOccupancy,
    prev: &BedOccupancy,
    ctx: &SceneContext,
) {
    // ── HSM base counters ──
    if prev == new_state {
        bed.ticks_in_current_state += 1;
    } else {
        bed.ticks_in_current_state = 0;
    }
    if new_state.occupied() {
        bed.occupied_duration_ticks += 1;
    } else {
        bed.occupied_duration_ticks = 0;
    }

    // ── State-local data ticks (via the enum, not Option fields) ──
    if let Some(data) = bed.state.sleeping_data_mut() {
        data.tick();
    }
    if let Some(data) = bed.state.restless_data_mut() {
        if let Some(bbox) = ctx.resident_bbox() {
            data.tick(bbox);
        }
    }

    // ── Getting-up phase ──
    bed.getting_up_phase.advance(new_state);
}

/// Emit clinical alerts for getting-up attempts and sustained edge presence.
pub(crate) fn emit_getting_up_attempt(bed: &mut BedState, events: &mut Vec<SceneEvent>) {
    // Progression: WasLying → WasSittingUp → Edge
    if bed.getting_up_phase == GettingUpPhase::WasSittingUp && bed.state.is_sitting_edge() {
        events.push(SceneEvent::Alert {
            severity: "info".into(),
            code: GETTING_UP_ATTEMPT.into(),
            detail: Some(format!(
                "bed {} getting-up attempt: progression lying→sitting_up→edge",
                bed.bed_id
            )),
            shadow: false,
        });
    }

    // Sustained edge alert — fires once per edge episode
    let sustained = bed.state.is_edge() && bed.ticks_in_current_state >= bed.edge_alert_threshold;
    if sustained && !bed.edge_alert_fired {
        bed.edge_alert_fired = true;
        events.push(SceneEvent::Alert {
            severity: "warning".into(),
            code: GETTING_UP_ATTEMPT.into(),
            detail: Some(format!(
                "bed {} getting-up attempt: {} sustained {} ticks",
                bed.bed_id,
                bed.state.display(),
                bed.ticks_in_current_state
            )),
            shadow: false,
        });
    }
    if !bed.state.is_edge() {
        bed.edge_alert_fired = false;
    }
}
