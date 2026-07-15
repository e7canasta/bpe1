//! # FsmContext trait — narrow interface to the shared blackboard.
//!
//! **Compile-time contract, not a runtime abstraction.**
//!
//! In production, `StateMachine::feed()` receives the concrete
//! `SceneContext` — monomorphised (no vtable on the context parameter).
//! In tests, the same FSM receives a [`MockFsmContext`] — same trait,
//! different implementor, separately monomorphised.  Both paths produce
//! identical `SceneEvent` sequences (verified by characterisation test).
//!
//! This enables:
//! - **Characterisation tests**: a mock `FsmContext` is sufficient to
//!   drive an entire domain pack end-to-end.
//! - **Domain-pack portability**: future packs (manufacturing, automotive)
//!   implement the trait without depending on elder-care internals.
//! - **Interface segregation**: each FSM only sees what it needs.
//!
//! # Anti-pattern
//!
//! Do NOT change `StateMachine::feed()` to take `&mut dyn FsmContextMut`.
//! That introduces vtable overhead in the superloop hot path with zero
//! benefit (there is exactly one implementor in production).  The trait
//! exists for testing and domain-pack contracts — use concrete types in
//! the production call chain.
//!
//! [`MockFsmContext`]: super::mock_context::MockFsmContext

use crate::capabilities_types::Capabilities;
use crate::timers::TimerRegistry;
use crate::BBox;
use mana_fsm::system::SystemMode;

use super::context::{TemporalContext, Zone, ZoneRegistry};

// ── Read-only context ────────────────────────────────────────────

/// Read-only view of the shared FSM blackboard.
///
/// Every FSM can depend on this trait for its `guards()` and
/// `state_display()` methods — no mutation needed.
pub trait DomainContext {
    fn capabilities(&self) -> &Capabilities;
    fn mode(&self) -> SystemMode;
    fn person_count(&self) -> u32;
    fn temporal(&self) -> &TemporalContext;
    fn zones(&self) -> &ZoneRegistry;
    fn zone(&self, id: &str) -> Option<&Zone>;
    fn timer_registry(&self) -> &TimerRegistry;
    fn guard_disabled(&self, id: &super::GuardId) -> bool;
    fn is_result_fresh(&self, stream_id: &str) -> bool;
    fn cooldown_elapsed(&self, key: &super::PerceptionKey) -> Option<std::time::Duration>;
}

// ── Mutable context ──────────────────────────────────────────────

/// Write-capable view of the shared FSM blackboard.
///
/// Used by `feed()` methods that update posture, location,
/// bed occupancy, and emit events.
pub trait DomainContextMut: DomainContext {
    fn set_mode(&mut self, mode: SystemMode);
    fn set_person_count(&mut self, count: u32);
    fn timer_registry_mut(&mut self) -> &mut TimerRegistry;
    fn mark_result_fresh(&mut self, stream: &str);
    fn update_detections(&mut self, bboxes: &[BBox]);
    fn emit(&mut self, events: Vec<super::SceneEvent>);
    fn drain_events(&mut self) -> Vec<super::SceneEvent>;
    fn record_execution(&mut self, key: &super::PerceptionKey);
    fn clear_stale_results(&mut self);
    fn evaluate_timers(&mut self);
    fn add_zone(&mut self, zone: Zone);
    fn disable_guard(&mut self, id: &super::GuardId);
    fn enable_guard(&mut self, id: &super::GuardId);
    fn clear_disabled_guards(&mut self);
}

// ── SceneContext implementations ─────────────────────────────────

/// Delegates to the inherent methods on `SceneContext` using
/// fully-qualified syntax to avoid recursion with trait methods.
#[allow(unconditional_recursion)]
impl DomainContext for super::SceneContext {
    fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }
    fn mode(&self) -> SystemMode {
        super::SceneContext::mode(self)
    }
    fn person_count(&self) -> u32 {
        super::SceneContext::person_count(self)
    }
    fn temporal(&self) -> &TemporalContext {
        super::SceneContext::temporal(self)
    }
    fn zones(&self) -> &ZoneRegistry {
        super::SceneContext::zones(self)
    }
    fn zone(&self, id: &str) -> Option<&Zone> {
        super::SceneContext::zone(self, id)
    }
    fn timer_registry(&self) -> &TimerRegistry {
        super::SceneContext::timer_registry(self)
    }
    fn guard_disabled(&self, id: &super::GuardId) -> bool {
        super::SceneContext::guard_disabled(self, id)
    }
    fn is_result_fresh(&self, stream_id: &str) -> bool {
        super::SceneContext::result_fresh(self, stream_id)
    }
    fn cooldown_elapsed(&self, key: &super::PerceptionKey) -> Option<std::time::Duration> {
        super::SceneContext::cooldown_elapsed(self, key)
    }
}

#[allow(unconditional_recursion)]
impl DomainContextMut for super::SceneContext {
    fn set_mode(&mut self, mode: SystemMode) {
        super::SceneContext::set_mode(self, mode);
    }
    #[allow(clippy::only_used_in_recursion)]
    fn set_person_count(&mut self, count: u32) {
        super::SceneContext::set_person_count(self, count);
    }
    fn timer_registry_mut(&mut self) -> &mut TimerRegistry {
        super::SceneContext::timer_registry_mut(self)
    }
    fn mark_result_fresh(&mut self, stream: &str) {
        super::SceneContext::mark_result_fresh(self, stream);
    }
    fn update_detections(&mut self, bboxes: &[BBox]) {
        super::SceneContext::update_detections(self, bboxes);
    }
    fn emit(&mut self, events: Vec<super::SceneEvent>) {
        super::SceneContext::emit(self, events);
    }
    fn drain_events(&mut self) -> Vec<super::SceneEvent> {
        super::SceneContext::drain_events(self)
    }
    fn record_execution(&mut self, key: &super::PerceptionKey) {
        super::SceneContext::record_execution(self, key);
    }
    fn clear_stale_results(&mut self) {
        super::SceneContext::clear_stale_results(self);
    }
    fn evaluate_timers(&mut self) {
        super::SceneContext::evaluate_timers(self);
    }
    fn add_zone(&mut self, zone: Zone) {
        super::SceneContext::add_zone(self, zone);
    }
    fn disable_guard(&mut self, id: &super::GuardId) {
        super::SceneContext::disable_guard(self, id);
    }
    fn enable_guard(&mut self, id: &super::GuardId) {
        super::SceneContext::enable_guard(self, id);
    }
    fn clear_disabled_guards(&mut self) {
        super::SceneContext::clear_disabled_guards(self);
    }
}
