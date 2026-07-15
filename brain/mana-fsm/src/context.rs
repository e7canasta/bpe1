//! # FsmContext — narrow kernel interface to the shared blackboard.
//!
//! The pure-kernel contract that every [`StateMachine`] depends on for
//! guard eligibility checks.  Domain crates extend this with accessors
//! for zones, person counts, timers, etc.
//!
//! # Anti-pattern
//!
//! Do NOT change `StateMachine::feed()` to take `&mut dyn FsmContextMut`.
//! That introduces vtable overhead in the superloop hot path with zero
//! benefit (there is exactly one implementor in production).  Use
//! concrete types in the production call chain.

use crate::guard::{GuardId, PerceptionKey};
use crate::system::SystemMode;
use core::time::Duration;

/// Read-only view of the shared FSM blackboard — kernel subset.
///
/// Every FSM can depend on this trait for its `guards()` method —
/// no mutation needed, no domain types.
pub trait FsmContext {
    fn mode(&self) -> SystemMode;
    fn guard_disabled(&self, id: &GuardId) -> bool;
    fn is_result_fresh(&self, stream_id: &str) -> bool;
    fn has_stream(&self, stream_id: &str) -> bool;
    fn cooldown_elapsed(&self, key: &PerceptionKey) -> Option<Duration>;
}

/// Write-capable kernel view of the shared FSM blackboard.
///
/// Used by `feed()` methods to record execution outcomes and manage
/// guard state — no domain types.
pub trait FsmContextMut: FsmContext {
    fn set_mode(&mut self, mode: SystemMode);
    fn record_execution(&mut self, key: &PerceptionKey);
    fn disable_guard(&mut self, id: &GuardId);
    fn enable_guard(&mut self, id: &GuardId);
    fn clear_disabled_guards(&mut self);
}
