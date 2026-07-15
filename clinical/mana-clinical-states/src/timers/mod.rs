//! TimerRegistry — hierarchical scoped timers for the superloop.
//!
//! Timers are identified by a [`TimerId`] with a [`TimerScope`] that
//! maps to the [`SceneContext`] namespace. Conditions are pure
//! functions `&SceneContext → bool`, making each timer independently
//! testable.
//!
//! # Evaluation cycle
//!
//! ```text
//! Superloop tick:
//!   1. TIMERS      timer_registry.evaluate(&ctx)    ← pre-feed
//!   2. EVALUATE    DAG → pop → infer
//!   3. FEED        feed cascade → ctx updated
//!   4. PUBLISH     events → Zenoh
//!   5. YIELD       sleep or spin
//! ```
//!
//! Composite conditions (cross-scope AND/OR of timers) are evaluated
//! lazily when their owning FSM queries them, not in a separate phase.

use super::SceneContext;

mod composite;
pub mod conditions;
mod id;
mod registry;
pub mod well_known;

pub use composite::CompositeCondition;
pub use id::{TimerCondition, TimerDef, TimerId, TimerKind, TimerScope};
pub use registry::TimerRegistry;

#[cfg(test)]
mod tests;
