//! TimerRegistry — hierarchical scoped timers for the superloop.
//!
//! The registry is evaluated once per cycle in the TIMERS phase
//! (before feed), using a two-phase collect-then-apply pattern to
//! avoid `&mut self` + `&SceneContext` borrow conflicts when the
//! registry lives inside SceneContext.

use super::id::{TimerDef, TimerId, TimerKind};
use super::SceneContext;
use std::collections::HashMap;

/// Accumulated state for a single timer, updated once per tick.
#[derive(Debug, Clone, Default)]
pub struct TimerState {
    pub ticks: u32,
    pub output: bool,
    /// Condition value from the previous tick.
    ///
    /// Only [`TimerKind::Tp`] reads this field for rising-edge
    /// detection. Other timer kinds write it for uniformity but
    /// never consume it.
    prev_condition: bool,
}

impl TimerState {
    fn advance(&mut self, condition: bool) {
        if condition {
            self.ticks = self.ticks.saturating_add(1);
        } else {
            self.ticks = 0;
        }
    }
}

/// Collection of timers evaluated once per superloop cycle.
///
/// Generic over the context type `C` (defaults to `SceneContext`).
/// Domain packs set `C` to their concrete context.
#[derive(Debug)]
pub struct TimerRegistry<C = SceneContext> {
    pub(crate) defs: Vec<TimerDef<C>>,
    pub(crate) states: HashMap<TimerId, TimerState>,
}

impl<C> Default for TimerRegistry<C> {
    fn default() -> Self {
        Self::new()
    }
}

impl<C> TimerRegistry<C> {
    #[must_use]
    pub fn new() -> Self {
        Self {
            defs: vec![],
            states: HashMap::new(),
        }
    }

    /// Append a timer definition.
    ///
    /// Each [`TimerId`] should be registered exactly once. Registering
    /// the same id twice produces two entries in the definition list,
    /// which will both evaluate against the same state entry.
    pub fn register(&mut self, def: TimerDef<C>) {
        self.defs.push(def);
    }

    /// Evaluate all registered timers for one tick.
    ///
    /// Convenience method for tests and external callers that hold
    /// `&mut TimerRegistry` and `&C` as separate variables.
    /// For the in-situ `SceneContext::evaluate_timers()` path, use the
    /// two-phase [`collect_conditions`] + [`evaluate_with_conditions`]
    /// to avoid a mutable+immutable borrow conflict.
    pub fn evaluate(&mut self, ctx: &C) {
        let conditions = self.collect_conditions(ctx);
        self.evaluate_with_conditions(&conditions);
    }

    /// Collect all timer condition results into a `Vec<bool>`.
    ///
    /// Phase 1 of two-phase evaluation. Returns one bool per registered
    /// timer, in registration order.
    pub(crate) fn collect_conditions(&self, ctx: &C) -> Vec<bool> {
        self.defs.iter().map(|def| (def.condition)(ctx)).collect()
    }

    /// Evaluate all timers against pre-computed condition results.
    ///
    /// Phase 2 of two-phase evaluation — call [`collect_conditions`] first.
    pub(crate) fn evaluate_with_conditions(&mut self, conditions: &[bool]) {
        for (def, &condition) in self.defs.iter().zip(conditions.iter()) {
            let state = self.states.entry(def.id.clone()).or_default();

            match def.kind {
                TimerKind::Duration => {
                    state.advance(condition);
                    state.output = state.ticks > 0;
                }
                TimerKind::Ton { threshold_ticks } => {
                    state.advance(condition);
                    state.output = state.ticks >= threshold_ticks;
                }
                TimerKind::Tof { threshold_ticks } => {
                    if condition {
                        state.ticks = 0;
                        state.output = true;
                    } else if state.output {
                        state.ticks = state.ticks.saturating_add(1);
                        if state.ticks >= threshold_ticks {
                            state.output = false;
                            state.ticks = 0;
                        }
                    }
                }
                TimerKind::Tp { pulse_width_ticks } => {
                    if state.output {
                        state.ticks = state.ticks.saturating_add(1);
                        if state.ticks >= pulse_width_ticks {
                            state.output = false;
                            state.ticks = 0;
                        }
                    }
                    let rising_edge = condition && !state.prev_condition;
                    if rising_edge && !state.output {
                        state.output = true;
                        state.ticks = 0;
                    }
                    state.prev_condition = condition;
                    continue;
                }
            }

            state.prev_condition = condition;
        }
    }

    /// Read a timer's accumulated ticks.
    #[must_use]
    pub fn ticks(&self, id: &TimerId) -> u32 {
        self.states.get(id).map_or(0, |s| s.ticks)
    }

    /// Read a timer's output (meaningful for Ton, Tof, Tp).
    #[must_use]
    pub fn output(&self, id: &TimerId) -> bool {
        self.states.get(id).is_some_and(|s| s.output)
    }

    /// Manually reset a timer.
    pub fn reset(&mut self, id: &TimerId) {
        if let Some(state) = self.states.get_mut(id) {
            state.ticks = 0;
            state.output = false;
            state.prev_condition = false;
        }
    }

    /// Reset all timers in a given scope.
    pub fn reset_scope(&mut self, scope: &super::id::TimerScope) {
        for (id, state) in &mut self.states {
            if id.scope == *scope {
                state.ticks = 0;
                state.output = false;
                state.prev_condition = false;
            }
        }
    }

    /// Number of registered timer definitions.
    #[must_use]
    pub fn len(&self) -> usize {
        self.defs.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.defs.is_empty()
    }
}
