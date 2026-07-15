//! HierarchicalState impl for BedState — entry/exit hooks and HSM lifecycle.
//!
//! # Lifecycle
//!
//! When a leaf-under-lying (Sleeping → TryingToSitUp) transitions,
//! only the leaf hooks fire — the `Lying` superstate is untouched.
//! When crossing superstates (Sleeping → SittingBack), the `Lying`
//! superstate's `on_exit` fires before `Sitting`'s `on_enter`.
//!
//! State-local data (`SleepingData`, `RestlessData`, `SitUpData`)
//! is embedded in the enum variant and consumed by `on_exit` to emit
//! clinical metrics events (SLEEP_METRICS, RESTLESS_METRICS, SIT_UP_METRICS).

use super::occupancy::{
    state_id_for_leaf, BedOccupancy, LyingState, OccupiedState, BED_EXIT, GETTING_UP_ATTEMPT,
};
use super::BedState;
use crate::hsm::{HierarchicalState, StateId};
use crate::SceneContext;
use crate::SceneEvent;
use std::mem;

// ── GettingUpPhase ───────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GettingUpPhase {
    None,
    WasLying,
    WasSittingUp,
}

impl GettingUpPhase {
    /// Advance the getting-up phase state machine each tick.
    pub(crate) fn advance(&mut self, new_state: &BedOccupancy) {
        match (*self, new_state) {
            (Self::None, s) if s.is_lying_substate() => *self = Self::WasLying,
            (
                Self::WasLying,
                BedOccupancy::Occupied(OccupiedState::Lying(LyingState::TryingToSitUp(_))),
            ) => *self = Self::WasSittingUp,
            (_, s) if s.is_lying_substate() => *self = Self::WasLying,
            (_, BedOccupancy::Empty) => *self = Self::None,
            _ => {}
        }
    }
}

// ── HierarchicalState impl ─────────────────────────────────────

impl HierarchicalState for BedState {
    type Event = super::occupancy::BedEvent;

    fn state_id(&self) -> StateId {
        state_id_for_leaf(self.state.leaf(), &self.bed_id)
    }

    fn state_display(&self) -> &'static str {
        self.state.display()
    }

    fn transition(
        &self,
        event: &super::occupancy::BedEvent,
        ctx: &SceneContext,
    ) -> Option<StateId> {
        let overlap = self.in_bed_overlap(ctx);
        super::transition::bed_transition(self.state.leaf(), event, overlap)
            .map(|new_leaf| state_id_for_leaf(new_leaf, &self.bed_id))
    }

    fn on_enter(&mut self, _ctx: &SceneContext) -> Vec<SceneEvent> {
        let mut events = Vec::new();

        match &self.state {
            BedOccupancy::Empty => {
                if self.prev_state.occupied() {
                    let occupied_ticks = mem::replace(&mut self.occupied_duration_ticks, 0);
                    events.push(SceneEvent::Alert {
                        severity: "warning".into(),
                        code: BED_EXIT.into(),
                        detail: Some(format!(
                            "bed {} exited: {} → empty after {} ticks occupied",
                            self.bed_id,
                            self.prev_state.display(),
                            occupied_ticks
                        )),
                        shadow: false,
                    });
                }
            }
            BedOccupancy::Occupied(OccupiedState::Lying(LyingState::TryingToSitUp(_))) => {
                events.push(SceneEvent::Alert {
                    severity: "info".into(),
                    code: GETTING_UP_ATTEMPT.into(),
                    detail: Some(format!(
                        "bed {} getting-up: resident trying to sit up from {}",
                        self.bed_id,
                        self.prev_state.display()
                    )),
                    shadow: false,
                });
            }
            _ => {}
        }

        events
    }

    fn on_exit(&mut self, _ctx: &SceneContext) -> Vec<SceneEvent> {
        let mut events = Vec::new();

        // ── Drain state-local data into clinical metrics ──
        match &self.state {
            BedOccupancy::Occupied(OccupiedState::Lying(LyingState::Sleeping(data))) => {
                events.push(SceneEvent::Alert {
                    severity: "info".into(),
                    code: "SLEEP_METRICS".into(),
                    detail: Some(format!(
                        "bed {} sleep episode: {} stillness ticks, entered at tick {}",
                        self.bed_id, data.total_stillness_ticks, data.entered_at_tick
                    )),
                    shadow: false,
                });
            }
            BedOccupancy::Occupied(OccupiedState::Lying(LyingState::Restless(data))) => {
                events.push(SceneEvent::Alert {
                    severity: "info".into(),
                    code: "RESTLESS_METRICS".into(),
                    detail: Some(format!(
                        "bed {} restlessness episode: {} ticks, max displacement {:.0}px (started at {})",
                        self.bed_id,
                        self.ticks_in_current_state,
                        data.peak_displacement,
                        data.entered_at_tick
                    )),
                    shadow: false,
                });
            }
            BedOccupancy::Occupied(OccupiedState::Lying(LyingState::TryingToSitUp(data))) => {
                events.push(SceneEvent::Alert {
                    severity: "info".into(),
                    code: "SIT_UP_METRICS".into(),
                    detail: Some(format!(
                        "bed {} sit-up episode ended: {} ticks (started at tick {})",
                        self.bed_id,
                        self.ticks_in_current_state,
                        data.head_elevation_started_at_tick
                    )),
                    shadow: false,
                });
            }
            _ => {}
        }

        events
    }
}
