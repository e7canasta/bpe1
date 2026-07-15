//! Composite conditions — Boolean expressions over timers.
//!
//! Evaluated in the COMPOSITES phase after `feed()` has updated
//! the shared context. Composite conditions combine timers from
//! different scopes (e.g. "night-time AND edge sustained ≥ 180 ticks").

use super::id::TimerId;
use super::registry::TimerRegistry;

/// Boolean expression combining timers from different scopes.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum CompositeCondition {
    /// True when the referenced timer's output is true.
    Timer(TimerId),
    /// True when the timer's ticks ≥ threshold.
    TimerAtLeast { id: TimerId, ticks: u32 },
    /// True when all sub-conditions are true.
    All(Vec<CompositeCondition>),
    /// True when at least one sub-condition is true.
    Any(Vec<CompositeCondition>),
    /// Inverted sub-condition.
    Not(Box<CompositeCondition>),
}

impl CompositeCondition {
    /// Evaluate against the current timer state.
    #[must_use]
    pub fn evaluate(&self, registry: &TimerRegistry) -> bool {
        match self {
            Self::Timer(id) => registry.output(id),
            Self::TimerAtLeast { id, ticks } => registry.ticks(id) >= *ticks,
            Self::All(conds) => conds.iter().all(|c| c.evaluate(registry)),
            Self::Any(conds) => conds.iter().any(|c| c.evaluate(registry)),
            Self::Not(cond) => !cond.evaluate(registry),
        }
    }
}
