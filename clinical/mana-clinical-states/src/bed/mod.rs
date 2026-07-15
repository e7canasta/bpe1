//! BedState HSM — hierarchical bed occupancy with entry/exit hooks.
//!
//! # Domain files
//!
//! | File | Clinical domain |
//! |------|-----------------|
//! | `occupancy.rs` | BedOccupancy 3-level enum, state-local data, StateId builders |
//! | `transition.rs` | Pure transition table — stateless leaf → leaf |
//! | `hsm.rs` | HierarchicalState impl + GettingUpPhase |
//! | `edge.rs` | Edge detection, sustained alert, getting-up progression |
//! | `tests/` | Split by clinical scenario |
//!
//! # HSM tree
//!
//! ```text
//! Bed("bed_0")                        [superstate]
//! ├── Empty                           [leaf]
//! └── Occupied                        [superstate, history=true]
//!     ├── Lying                       [superstate]
//!     │   ├── Sleeping(SleepingData)  [leaf + local data]
//!     │   ├── Restless(RestlessData)  [leaf + local data]
//!     │   └── TryingToSitUp(SitUpData)[leaf + local data]
//!     ├── Sitting                     [superstate]
//!     │   ├── SittingBack             [leaf]
//!     │   └── SittingEdge             [leaf]
//!     └── StandingEdge                [leaf]
//! ```
//!
//! State-local data is embedded in the enum variant. When the state changes,
//! `on_exit` drains the data into clinical metrics (SLEEP_METRICS,
//! RESTLESS_METRICS, SIT_UP_METRICS) and `on_enter` initialises fresh data.

use crate::hsm::HierarchicalState;
use crate::roi::RoiDef;
use crate::PerceptionResult;
use crate::{BBox, DynFsm, FsmId, GuardId, SceneContext, SceneEvent, StateMachine};

mod edge;
mod hsm;
pub mod occupancy; // pub for `bed_phase` / `BedPhase` (leaf → clinical phase); internals stay pub(crate)
mod transition;

#[cfg(test)]
mod tests;

use edge::{emit_getting_up_attempt, update_timers};
use hsm::GettingUpPhase;
pub(crate) use occupancy::{BedEvent, BedOccupancy};
use transition::bed_transition;

#[derive(Debug)]
pub struct BedState {
    id: FsmId,
    pub(crate) state: BedOccupancy,
    active: bool,
    pub(crate) bed_id: String,
    bed_roi: Option<RoiDef>,

    pub(crate) prev_state: BedOccupancy,
    pub(crate) ticks_in_current_state: u32,
    pub(crate) occupied_duration_ticks: u32,
    pub(crate) edge_alert_threshold: u32,
    pub(crate) getting_up_phase: GettingUpPhase,
    pub(crate) edge_alert_fired: bool,

    children: Vec<Box<DynFsm>>,
}

impl BedState {
    #[must_use]
    pub fn new(
        id: FsmId,
        bed_id: String,
        bed_roi: Option<RoiDef>,
        edge_alert_threshold: u32,
    ) -> Self {
        assert!(
            edge_alert_threshold > 0,
            "edge_alert_threshold must be >= 1, got {edge_alert_threshold}"
        );
        Self {
            id,
            state: BedOccupancy::Empty,
            active: false,
            bed_id,
            bed_roi,
            prev_state: BedOccupancy::Empty,
            ticks_in_current_state: 0,
            occupied_duration_ticks: 0,
            edge_alert_threshold,
            getting_up_phase: GettingUpPhase::None,
            edge_alert_fired: false,
            children: Vec::new(),
        }
    }

    #[must_use]
    pub fn bed_occupied(&self) -> bool {
        self.state.occupied()
    }

    pub fn add_child(&mut self, child: Box<DynFsm>) {
        self.children.push(child);
    }

    pub(crate) fn in_bed_overlap(&self, ctx: &SceneContext) -> bool {
        let Some(bbox) = ctx.resident_bbox() else {
            return false;
        };
        let Some(ref roi) = self.bed_roi else {
            return false;
        };
        let ri = BBox {
            x: roi.x,
            y: roi.y,
            w: roi.w,
            h: roi.h,
            conf: 0.0,
        };
        super::aabb_overlap(bbox, &ri)
    }
}

impl StateMachine<SceneContext> for BedState {
    fn id(&self) -> FsmId {
        self.id
    }

    fn name(&self) -> &'static str {
        "bed"
    }

    fn active(&self) -> bool {
        self.active
    }

    fn set_active(&mut self, active: bool) {
        self.active = active;
        if !active {
            self.state = BedOccupancy::Empty;
            self.prev_state = BedOccupancy::Empty;
            self.ticks_in_current_state = 0;
            self.occupied_duration_ticks = 0;
            self.getting_up_phase = GettingUpPhase::None;
            self.edge_alert_fired = false;
            for child in &mut self.children {
                child.set_active(false);
            }
        }
    }

    fn state_display(&self) -> &'static str {
        self.state.display()
    }

    fn children(&self) -> &[Box<DynFsm>] {
        &self.children
    }

    fn children_mut(&mut self) -> &mut [Box<DynFsm>] {
        &mut self.children
    }

    fn reconfigure(&mut self, fsm: &dyn core::any::Any) -> bool {
        let Some(fsm) = fsm.downcast_ref::<crate::config::FsmConfig>() else {
            return false;
        };
        let changed = self.edge_alert_threshold != fsm.edge_alert_ticks;
        self.edge_alert_threshold = fsm.edge_alert_ticks;
        changed
    }

    /// Feed posture/location into the bed HSM.
    ///
    /// # Phase sequence (PLC scan cycle pattern)
    ///
    /// 1. READ    — posture + location from ctx
    /// 2. EVALUATE — bed_transition() pure function → new leaf
    /// 3. INJECT  — vacated override (person_count == 0 for ≥2 ticks → Empty)
    /// 4. HOOKS   — on_exit(prev) → state = new → on_enter(new)
    /// 5. TICK    — temporal counters, stillness, displacement, getting-up phase
    /// 6. PUBLISH — ctx.set_bed_* + edge alert emission
    ///
    /// Hooks are called directly (not via `feed_hsm()`) because the enum-based
    /// hierarchy self-contains all superstate transitions: when Sleeping →
    /// TryingToSitUp, both are leaf variants under Lying, and the hooks on this
    /// single struct handle entry/exit for the changed leaf. When Sleeping →
    /// SittingBack, the `on_exit`/`on_enter` pair covers exiting the Lying
    /// superstate and entering Sitting — no recursive substate traversal needed.
    fn feed(
        &mut self,
        _guard_id: &GuardId,
        _result: Option<&PerceptionResult>,
        ctx: &mut SceneContext,
    ) -> Vec<SceneEvent> {
        if !self.active {
            return vec![];
        }

        let posture = ctx.resident_posture();
        let location = ctx.resident_location();
        let in_bed_overlap = self.in_bed_overlap(ctx);
        let prev = self.state.clone();

        let event = BedEvent::Observation { posture, location };
        let new_leaf = bed_transition(self.state.leaf(), &event, in_bed_overlap);
        let mut new_state = match new_leaf {
            Some(leaf) => BedOccupancy::from_leaf(leaf, ctx.temporal().tick_count),
            None => self.state.clone(),
        };

        // ── Vacated injection ──
        if !new_state.is_empty() {
            let empty_ticks = ctx
                .timer_registry()
                .ticks(&crate::timers::well_known::empty_duration());
            if empty_ticks >= 2 {
                new_state = BedOccupancy::Empty;
            }
        }

        // HSM hooks: exit old state, enter new state.
        let mut events = Vec::new();
        if new_state != prev {
            self.prev_state = prev.clone();
            events.extend(self.on_exit(ctx));
            self.state = new_state.clone();
            events.extend(self.on_enter(ctx));
            events.push(SceneEvent::StateChange {
                fsm: self.name().into(),
                from: prev.display().into(),
                to: new_state.display().into(),
            });
        }

        // Temporal tracking
        update_timers(self, &new_state, &prev, ctx);

        // Publish to ctx
        ctx.set_bed_occupied(new_state.occupied());
        ctx.set_edge(new_state.is_edge());
        ctx.set_bed_leaf(new_state.display());

        // Getting-up and edge alerts
        emit_getting_up_attempt(self, &mut events);

        events
    }
}
